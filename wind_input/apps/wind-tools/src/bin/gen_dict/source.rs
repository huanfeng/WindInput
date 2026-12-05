//! 自维护源数据仓（WindInputDicts）的读取与组装。
//!
//! 源仓把五笔 86 码表拆成「方案无关词表」（只有文字与权重档位）和「方案层」（单字分级编码、
//! 规则推不出的条目）。本模块把它们组装回与原 jidian 等价的条目序列，下游赋权与排序逻辑不变。
//!
//! 主表条目按**规范序**排列：编码升序 → 空权重最前 → 权重降序 → 单字先于词组 → 读入序。
//! 空权重只出现在容错码词上，上游把它们放在同码最前；`orig_pos` 取规范序下标，
//! 上游候选序快照与简码组内定序都依赖它。

use crate::config::SourceFiles;
use crate::entry::Entry;
use crate::reverse::{CharCodes, encode_phrase};
use std::collections::HashMap;
use std::path::Path;

/// 组装结果。
pub struct SourceSet {
    /// 主表：默认启用的单字分级 + 词组（规则出码）+ overrides，规范序。
    pub main: Vec<Entry>,
    /// 扩展库：CJK 词在前（规则码或替换码），其后是各带码文件（emoji/english/symbols），各自保持文件序。
    pub extra: Vec<Entry>,
    /// 行政区域：保留分组行与行序。
    pub district: Vec<DistrictRow>,
    /// 生僻字分级（默认关的独立库），规范序。
    pub rare: Vec<Entry>,
}

/// 行政区域的一行；分组行 `text` 为 `## 名称`、`code` 为空。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DistrictRow {
    pub text: String,
    pub code: String,
    pub weight: String,
    pub comment: String,
}

/// 源文件的一行。
struct RawRow {
    group: Option<String>,
    cols: Vec<String>,
}

struct RawFile {
    columns: Vec<String>,
    rows: Vec<RawRow>,
}

impl RawFile {
    fn idx(&self, name: &str) -> Option<usize> {
        self.columns.iter().position(|c| c == name)
    }
}

fn get(cols: &[String], idx: Option<usize>) -> &str {
    idx.and_then(|i| cols.get(i))
        .map(|s| s.trim())
        .unwrap_or("")
}

/// 读源仓文件：头部须有单行 `columns: [a, b, …]`，正文 TAB 分隔，`##` 为分组行，`#` 为注释。
fn read_file(path: &Path) -> anyhow::Result<RawFile> {
    let raw = std::fs::read_to_string(path)
        .map_err(|e| anyhow::anyhow!("读取源文件失败 {}: {e}", path.display()))?;
    let normalized = wind_utils::text::normalize_input(&raw);
    let text: &str = normalized.as_ref();
    let mut columns = Vec::new();
    let mut rows = Vec::new();
    let mut in_body = false;
    for line in text.lines() {
        let line = line.trim_end_matches('\r');
        if !in_body {
            if line.trim() == "..." {
                in_body = true;
            } else if let Some(rest) = line.trim().strip_prefix("columns:") {
                let list = rest.split('#').next().unwrap_or("").trim();
                let list = list.trim_start_matches('[').trim_end_matches(']');
                columns = list
                    .split(',')
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect();
            }
            continue;
        }
        if line.trim().is_empty() {
            continue;
        }
        if let Some(g) = line.strip_prefix("##") {
            rows.push(RawRow {
                group: Some(g.trim().to_string()),
                cols: Vec::new(),
            });
            continue;
        }
        if line.trim_start().starts_with('#') {
            continue;
        }
        rows.push(RawRow {
            group: None,
            cols: line.split('\t').map(str::to_string).collect(),
        });
    }
    if columns.is_empty() {
        anyhow::bail!("{} 缺少 columns: [...] 声明", path.display());
    }
    if !in_body {
        anyhow::bail!("{} 缺少头部结束标记 ...", path.display());
    }
    Ok(RawFile { columns, rows })
}

/// 主表一行：权重原文（可空）与读入序，用于规范序排序。
struct Coded {
    text: String,
    code: String,
    weight: Option<i64>,
    seq: usize,
}

/// 与 `parse::parse_jidian` 同语义：空或非正数按 10。
fn effective_weight(w: Option<i64>) -> i64 {
    w.filter(|w| *w > 0).unwrap_or(10)
}

fn parse_weight(s: &str) -> Option<i64> {
    if s.is_empty() { None } else { s.parse().ok() }
}

fn read_coded(root: &Path, rel: &str, out: &mut Vec<Coded>) -> anyhow::Result<()> {
    let f = read_file(&root.join(rel))?;
    let (it, ic, iw) = (f.idx("text"), f.idx("code"), f.idx("weight"));
    if it.is_none() || ic.is_none() {
        anyhow::bail!("{rel} 须含 text 与 code 列");
    }
    for r in f.rows.iter().filter(|r| r.group.is_none()) {
        let (text, code) = (get(&r.cols, it), get(&r.cols, ic));
        if text.is_empty() || code.is_empty() {
            anyhow::bail!("{rel} 有缺文字或编码的行: {:?}", r.cols.join("\t"));
        }
        let seq = out.len();
        out.push(Coded {
            text: text.to_string(),
            code: code.to_string(),
            weight: parse_weight(get(&r.cols, iw)),
            seq,
        });
    }
    Ok(())
}

fn canonical_sort(rows: &mut [Coded]) {
    rows.sort_by(|a, b| {
        let key = |r: &Coded| {
            (
                r.weight.is_some(),
                -(r.weight.unwrap_or(0)),
                r.text.chars().nth(1).is_some(),
                r.seq,
            )
        };
        a.code.cmp(&b.code).then_with(|| key(a).cmp(&key(b)))
    });
}

/// 单字 → 全码：最长码；同长取权重高者，再平取规范序在前者。词组出码只认全码
/// （「为」的首选是一级简码 o，全码是 ylyi）。
pub fn build_full_code_map<'a>(rows: impl Iterator<Item = (&'a str, &'a str, i64)>) -> CharCodes {
    let mut best: HashMap<char, (String, i64)> = HashMap::new();
    for (text, code, w) in rows {
        let mut it = text.chars();
        let (Some(c), None) = (it.next(), it.next()) else {
            continue;
        };
        let better = match best.get(&c) {
            None => true,
            Some((cur, cw)) => (code.len(), w) > (cur.len(), *cw),
        };
        if better {
            best.insert(c, (code.to_string(), w));
        }
    }
    best.into_iter().map(|(c, (code, _))| (c, code)).collect()
}

fn into_entries(rows: Vec<Coded>) -> Vec<Entry> {
    rows.into_iter()
        .enumerate()
        .map(|(i, r)| Entry::new(r.text, r.code, effective_weight(r.weight), i))
        .collect()
}

fn derive(text: &str, full: &CharCodes, rel: &str) -> anyhow::Result<String> {
    encode_phrase(text, full).ok_or_else(|| {
        let missing: String = text.chars().filter(|c| !full.contains_key(c)).collect();
        anyhow::anyhow!("{rel}: 「{text}」无法按规则出码，单字分级里缺少: {missing}")
    })
}

pub fn load_source(root: &Path, files: &SourceFiles) -> anyhow::Result<SourceSet> {
    // ── 单字与 overrides ──
    let mut chars = Vec::new();
    for rel in &files.main_chars {
        read_coded(root, rel, &mut chars)?;
    }
    let mut rare = Vec::new();
    for rel in &files.rare_chars {
        read_coded(root, rel, &mut rare)?;
    }
    let mut overrides = Vec::new();
    for rel in &files.main_overrides {
        read_coded(root, rel, &mut overrides)?;
    }

    let mut all_singles: Vec<&Coded> = chars.iter().chain(&overrides).chain(&rare).collect();
    all_singles.sort_by(|a, b| a.code.cmp(&b.code).then(a.seq.cmp(&b.seq)));
    let full = build_full_code_map(
        all_singles
            .iter()
            .map(|r| (r.text.as_str(), r.code.as_str(), effective_weight(r.weight))),
    );

    // ── 主表：单字 → 词组 → overrides 的读入序 ──
    let mut main = chars;
    for rel in &files.main_words {
        let f = read_file(&root.join(rel))?;
        let (it, iw) = (f.idx("text"), f.idx("weight"));
        for r in f.rows.iter().filter(|r| r.group.is_none()) {
            let text = get(&r.cols, it);
            if text.is_empty() {
                continue;
            }
            let code = derive(text, &full, rel)?;
            let seq = main.len();
            main.push(Coded {
                text: text.to_string(),
                code,
                weight: parse_weight(get(&r.cols, iw)),
                seq,
            });
        }
    }
    for mut o in overrides {
        o.seq = main.len();
        main.push(o);
    }
    canonical_sort(&mut main);
    canonical_sort(&mut rare);

    // ── 扩展库 ──
    let mut extra = Vec::new();
    if !files.extra_words.is_empty() {
        let mut codes: HashMap<String, String> = HashMap::new();
        if !files.extra_codes.is_empty() {
            let f = read_file(&root.join(&files.extra_codes))?;
            let (it, ic) = (f.idx("text"), f.idx("code"));
            for r in f.rows.iter().filter(|r| r.group.is_none()) {
                codes.insert(get(&r.cols, it).to_string(), get(&r.cols, ic).to_string());
            }
        }
        let rel = &files.extra_words;
        let f = read_file(&root.join(rel))?;
        let (it, iw) = (f.idx("text"), f.idx("weight"));
        for r in f.rows.iter().filter(|r| r.group.is_none()) {
            let text = get(&r.cols, it);
            if text.is_empty() {
                continue;
            }
            let code = match codes.get(text) {
                Some(c) => c.clone(),
                None => derive(text, &full, rel)?,
            };
            let w = get(&r.cols, iw).parse().unwrap_or(0);
            let pos = extra.len();
            extra.push(Entry::new(text.to_string(), code, w, pos));
        }
    }
    for rel in &files.extra_coded {
        let f = read_file(&root.join(rel))?;
        let (it, ic, iw) = (f.idx("text"), f.idx("code"), f.idx("weight"));
        for r in f.rows.iter().filter(|r| r.group.is_none()) {
            let w = get(&r.cols, iw).parse().unwrap_or(0);
            let pos = extra.len();
            extra.push(Entry::new(
                get(&r.cols, it).to_string(),
                get(&r.cols, ic).to_string(),
                w,
                pos,
            ));
        }
    }

    // ── 行政区域 ──
    let mut district = Vec::new();
    if !files.district_words.is_empty() {
        let rel = &files.district_words;
        let f = read_file(&root.join(rel))?;
        let (it, iw, ic) = (f.idx("text"), f.idx("weight"), f.idx("comment"));
        for r in &f.rows {
            if let Some(g) = &r.group {
                district.push(DistrictRow {
                    text: format!("## {g}"),
                    code: String::new(),
                    weight: String::new(),
                    comment: String::new(),
                });
                continue;
            }
            let text = get(&r.cols, it);
            district.push(DistrictRow {
                text: text.to_string(),
                code: derive(text, &full, rel)?,
                weight: get(&r.cols, iw).to_string(),
                comment: get(&r.cols, ic).to_string(),
            });
        }
    }

    Ok(SourceSet {
        main: into_entries(main),
        extra,
        district,
        rare: into_entries(rare),
    })
}

#[cfg(test)]
#[path = "source_tests.rs"]
mod tests;
