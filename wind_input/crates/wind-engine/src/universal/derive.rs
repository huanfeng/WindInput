//! 派生纯函数：源条目 + 出码 / 注音回调 + 权重锚点 → 派生词库行，及派生文件的读写格式。

use std::collections::HashMap;
use std::path::Path;

use wind_dict::weight_tier::{TIER_DEFAULT, WeightTier};

use crate::pinyin::generate::ReadingOptions;

/// 派生算法版本：派生规则或产物格式变了就改，进派生键。
pub const DERIVE_VERSION: &str = "universal-derive/v1";

/// 派生文件头里记派生键、条数的注释前缀。
const KEY_PREFIX: &str = "# derive-key: ";
const STATS_PREFIX: &str = "# derive-stats: ";

/// 一条源条目（`wind_store::universal::UEntry` 的借用视图）。
#[derive(Debug, Clone, Copy)]
pub struct DeriveInput<'a> {
    pub text: &'a str,
    pub pinyin: Option<&'a str>,
    pub weight: Option<i32>,
}

/// 派生结果：`(文字, 编码, 方案轴权重)` 行，与派生失败的文字数。
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Derived {
    pub rows: Vec<(String, String, i32)>,
    pub failed: usize,
}

/// 档位 → 方案轴权重；没写权重取缺省档。没有锚点时档位截到 0–10000 直接用。
pub fn scheme_weight(tier: Option<&WeightTier>, w: Option<i32>) -> i32 {
    let t = w.unwrap_or(TIER_DEFAULT);
    match tier {
        Some(x) => x.to_scheme(t),
        None => t.clamp(0, 10_000),
    }
}

/// 备选读音的权重：减半，正权重不低于 1。
fn alternate_weight(w: i32) -> i32 {
    if w > 1 { w / 2 } else { w }
}

/// 同一文字多行时取最大档位；保持首次出现的顺序。
fn texts_with_weight<'a>(
    entries: impl Iterator<Item = &'a DeriveInput<'a>>,
    tier: Option<&WeightTier>,
) -> Vec<(&'a str, i32)> {
    let mut at: HashMap<&str, usize> = HashMap::new();
    let mut out: Vec<(&str, i32)> = Vec::new();
    for e in entries {
        let w = scheme_weight(tier, e.weight);
        match at.get(e.text) {
            Some(&i) => out[i].1 = out[i].1.max(w),
            None => {
                at.insert(e.text, out.len());
                out.push((e.text, w));
            }
        }
    }
    out
}

/// 去掉同 (文字, 编码) 的重复行，留最大权重，保序。
fn dedup_rows(rows: Vec<(String, String, i32)>) -> Vec<(String, String, i32)> {
    let mut at: HashMap<(String, String), usize> = HashMap::new();
    let mut out: Vec<(String, String, i32)> = Vec::with_capacity(rows.len());
    for (t, c, w) in rows {
        match at.get(&(t.clone(), c.clone())) {
            Some(&i) => out[i].2 = out[i].2.max(w),
            None => {
                at.insert((t.clone(), c.clone()), out.len());
                out.push((t, c, w));
            }
        }
    }
    out
}

/// 码表：去重后的文字批量出码（`encode_all` 同序返回各词的全部码，出不了码为空），每码一行。
pub fn derive_codetable(
    entries: &[DeriveInput<'_>],
    encode_all: impl FnOnce(&[&str]) -> Vec<Vec<String>>,
    tier: Option<&WeightTier>,
) -> Derived {
    let texts = texts_with_weight(entries.iter(), tier);
    let words: Vec<&str> = texts.iter().map(|(t, _)| *t).collect();
    let codes = encode_all(&words);
    let mut d = Derived::default();
    let mut rows = Vec::new();
    for (i, (text, w)) in texts.iter().enumerate() {
        let cs: Vec<&String> = codes
            .get(i)
            .map(|v| v.iter().filter(|c| !c.is_empty()).collect())
            .unwrap_or_default();
        if cs.is_empty() {
            d.failed += 1;
            continue;
        }
        for c in cs {
            rows.push(((*text).to_string(), c.clone(), *w));
        }
    }
    d.rows = dedup_rows(rows);
    d
}

/// 拼音：带拼音的行原样用；某文字一行拼音都没带时才注音（`readings` 同序返回各词的读音，主读音在首），
/// 主读音取档位权重、备选减半。
pub fn derive_pinyin(
    entries: &[DeriveInput<'_>],
    as_name: bool,
    readings: impl FnOnce(&[&str], ReadingOptions) -> Vec<Vec<String>>,
    tier: Option<&WeightTier>,
) -> Derived {
    let mut rows = Vec::new();
    let mut explicit: std::collections::HashSet<&str> = std::collections::HashSet::new();
    for e in entries {
        if let Some(p) = e.pinyin.filter(|p| !p.trim().is_empty()) {
            explicit.insert(e.text);
            rows.push((
                e.text.to_string(),
                p.trim().to_string(),
                scheme_weight(tier, e.weight),
            ));
        }
    }
    let todo = texts_with_weight(entries.iter().filter(|e| !explicit.contains(e.text)), tier);
    let words: Vec<&str> = todo.iter().map(|(t, _)| *t).collect();
    let opts = ReadingOptions {
        alternates: true,
        as_name,
    };
    let got = if words.is_empty() {
        Vec::new()
    } else {
        readings(&words, opts)
    };
    let mut d = Derived::default();
    for (i, (text, w)) in todo.iter().enumerate() {
        let rs: Vec<&String> = got
            .get(i)
            .map(|v| v.iter().filter(|r| !r.is_empty()).collect())
            .unwrap_or_default();
        if rs.is_empty() {
            d.failed += 1;
            continue;
        }
        for (k, r) in rs.into_iter().enumerate() {
            let rw = if k == 0 { *w } else { alternate_weight(*w) };
            rows.push(((*text).to_string(), r.clone(), rw));
        }
    }
    d.rows = dedup_rows(rows);
    d
}

/// 派生文件正文：rime 词库形态，列 `[text, code, weight]`，头部注释记派生键与条数。
pub fn render_derived(label: &str, key: &str, d: &Derived) -> String {
    let name: String = label
        .chars()
        .filter(|c| !c.is_control() && *c != '"' && *c != '\\')
        .collect();
    let mut s = format!(
        "# 清风输入法通用词库派生文件（自动生成，改动会被覆盖）\n{KEY_PREFIX}{key}\n{STATS_PREFIX}{} {}\n---\nname: \"{name}\"\ncolumns: [text, code, weight]\n...\n",
        d.rows.len(),
        d.failed
    );
    for (t, c, w) in &d.rows {
        s.push_str(t);
        s.push('\t');
        s.push_str(c);
        s.push('\t');
        s.push_str(&w.to_string());
        s.push('\n');
    }
    s
}

/// 派生文件头：派生键、行数、失败数。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DerivedMeta {
    pub key: String,
    pub rows: usize,
    pub failed: usize,
}

/// 读派生文件头；文件不在或没有键为 `None`。只读到 `---` 为止。
pub fn read_derived_meta(path: &Path) -> Option<DerivedMeta> {
    use std::io::BufRead;
    let f = std::fs::File::open(path).ok()?;
    let (mut key, mut rows, mut failed) = (None, 0, 0);
    for line in std::io::BufReader::new(f).lines().take(8) {
        let line = line.ok()?;
        if line.trim_end() == "---" {
            break;
        }
        if let Some(k) = line.strip_prefix(KEY_PREFIX) {
            key = Some(k.trim().to_string());
        } else if let Some(st) = line.strip_prefix(STATS_PREFIX) {
            let mut it = st.split_whitespace().map(|x| x.parse().unwrap_or(0));
            rows = it.next().unwrap_or(0);
            failed = it.next().unwrap_or(0);
        }
    }
    Some(DerivedMeta {
        key: key?,
        rows,
        failed,
    })
}

#[cfg(test)]
#[path = "derive_tests.rs"]
mod tests;
