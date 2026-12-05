//! rime `.dict.yaml` 词库解析。
//!
//! 头部声明 `columns:` 时按列名定位，无声明时退回 `[text, code, weight]`。
//! 现在只用于回读本工具写出的扩展库产物（白霜补充库要据此去重）。
//!
//! 列名缺省顺序是 librime 的规定（见记忆 reference_rime_dict_yaml_format），
//! **不是**猜的——按行内容猜列序正是本仓踩过的坑。

use crate::entry::Entry;
use std::io::{BufRead, BufReader};
use std::path::Path;

/// 解析 jidian 主词库。
pub fn parse_jidian(path: &Path) -> anyhow::Result<Vec<Entry>> {
    let f = std::fs::File::open(path)
        .map_err(|e| anyhow::anyhow!("打开 jidian 失败 {}: {e}", path.display()))?;

    let (mut col_text, mut col_code, mut col_weight) = (0i32, 1i32, 2i32);
    let mut in_header = true;
    let mut in_columns = false;
    let mut col_names: Vec<String> = Vec::new();
    let mut entries = Vec::new();

    for line in BufReader::new(f).lines() {
        let line = line?;
        if in_header {
            let trimmed = line.trim();
            if trimmed == "..." {
                if !col_names.is_empty() {
                    // 有显式声明就完全以它为准：未出现的列标 -1（取值恒为空）
                    col_text = -1;
                    col_code = -1;
                    col_weight = -1;
                    for (i, name) in col_names.iter().enumerate() {
                        match name.as_str() {
                            "text" => col_text = i as i32,
                            "code" => col_code = i as i32,
                            "weight" => col_weight = i as i32,
                            _ => {}
                        }
                    }
                }
                in_header = false;
                continue;
            }
            if trimmed.starts_with("columns:") {
                in_columns = true;
                col_names.clear();
                continue;
            }
            if in_columns {
                if let Some(name) = trimmed.strip_prefix("- ") {
                    let name = match name.find('#') {
                        Some(i) => &name[..i],
                        None => name,
                    };
                    let name = name.trim();
                    if !name.is_empty() {
                        col_names.push(name.to_string());
                    }
                } else if !trimmed.is_empty() && !trimmed.starts_with('#') {
                    in_columns = false;
                }
            }
            continue;
        }

        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let parts: Vec<&str> = trimmed.split('\t').collect();
        let get = |idx: i32| -> &str {
            if idx < 0 || idx as usize >= parts.len() {
                ""
            } else {
                parts[idx as usize].trim()
            }
        };
        let text = get(col_text);
        let code = get(col_code);
        if text.is_empty() || code.is_empty() {
            continue;
        }
        // 缺省优先级 10 = jidian 的最低档，与 Go 版一致
        let weight = match get(col_weight) {
            "" => 10,
            s => s.parse::<i64>().ok().filter(|w| *w > 0).unwrap_or(10),
        };
        let pos = entries.len();
        entries.push(Entry::new(text.to_string(), code.to_string(), weight, pos));
    }
    Ok(entries)
}

#[cfg(test)]
#[path = "parse_tests.rs"]
mod tests;
