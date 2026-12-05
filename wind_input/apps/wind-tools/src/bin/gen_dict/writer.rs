//! 词库与分析报告的写出。
//!
//! 所有输出都走 `.tmp` + rename 的原子替换：生成过程被中断时，宁可留下旧词库，
//! 也不能留下半截文件——半截的 .dict.yaml 会被引擎当成完整词库加载。

use crate::config::Config;
use crate::entry::Entry;
use crate::extra::Category;
use crate::order_report::{Change, Summary};
use crate::shortcode::Conflict;
use std::io::{BufWriter, Write};
use std::path::Path;

/// 词库头部里不解析 `sort:` 的说明。
///
/// 那是 librime 的库内同码排序键，WindInput 从不读它。写出来只会让人以为改它有用——
/// 排序实际由方案 `wubi86.schema.toml` 的 `[[dictionaries]]` 决定。
const SORT_NOTE: &[&str] = &[
    "# 排序不由本文件决定，见方案 wubi86.schema.toml 的 [[dictionaries]]：",
    "# base_order 定库间分档，default_weight 抹平整库权重可退化为文件顺序。",
];

fn atomic_write(
    path: &Path,
    render: impl FnOnce(&mut dyn Write) -> std::io::Result<()>,
) -> anyhow::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension("tmp");
    {
        let f = std::fs::File::create(&tmp)?;
        let mut bw = BufWriter::new(f);
        if let Err(e) = render(&mut bw) {
            let _ = std::fs::remove_file(&tmp);
            return Err(e.into());
        }
        bw.flush()?;
    }
    // Windows 的 rename 不覆盖已存在目标，须先删
    let _ = std::fs::remove_file(path);
    std::fs::rename(&tmp, path)?;
    Ok(())
}

pub fn write_frost_dict(path: &Path, entries: &[Entry], version: &str) -> anyhow::Result<()> {
    atomic_write(path, |w| {
        writeln!(w, "# 白霜拼音基础词库生成的五笔补充词库，GPL-3.0")?;
        writeln!(w, "# 来源: https://github.com/gaboolic/rime-frost")?;
        writeln!(w, "---")?;
        writeln!(w, "name: wubi86_frost")?;
        writeln!(w, "version: \"{version}\"")?;
        writeln!(w, "columns:")?;
        writeln!(w, "  - code")?;
        writeln!(w, "  - text")?;
        writeln!(w, "  - weight")?;
        writeln!(w, "...")?;
        for e in entries {
            writeln!(w, "{}\t{}\t{}", e.code, e.text, e.weight)?;
        }
        Ok(())
    })
}

/// 写出五笔主词库。
pub fn write_main_dict(
    path: &Path,
    entries: &[Entry],
    cfg: &Config,
    version: &str,
) -> anyhow::Result<()> {
    atomic_write(path, |w| {
        writeln!(w, "# Rime dictionary")?;
        writeln!(w, "# encoding: utf-8")?;
        writeln!(w, "#")?;
        writeln!(w, "# WindInput 五笔86词库")?;
        writeln!(
            w,
            "# 来源: WindInputDicts（https://github.com/huanfeng/WindInputDicts，派生自 rime-wubi86-jidian）"
        )?;
        writeln!(
            w,
            "# 处理: 按 unigram 真实词频重新排序，单字提权（×{:.1}），生僻字保底权重",
            cfg.char_boost_factor
        )?;
        writeln!(w, "# 生成: wind-tools/gen_dict  版本: {version}")?;
        writeln!(w, "---")?;
        writeln!(w, "name: {}", cfg.output_name)?;
        writeln!(w, "version: \"{version}\"")?;
        for line in SORT_NOTE {
            writeln!(w, "{line}")?;
        }
        if !cfg.import_tables.is_empty() {
            writeln!(w, "import_tables:")?;
            for t in &cfg.import_tables {
                writeln!(w, "  - {t}")?;
            }
        }
        writeln!(w, "columns:")?;
        writeln!(w, "  - code")?;
        writeln!(w, "  - text")?;
        writeln!(w, "  - weight")?;
        writeln!(w, "...")?;
        for e in entries {
            writeln!(w, "{}\t{}\t{}", e.code, e.text, e.weight)?;
        }
        Ok(())
    })
}

/// 写出拆分后的扩展词库。
pub fn write_extra_dict(
    path: &Path,
    entries: &mut [Entry],
    name: &str,
    cat: Category,
    version: &str,
) -> anyhow::Result<()> {
    // 编码升序 → 同码权重降序 → 文本升序（末级保证同权时输出稳定）
    entries.sort_by(|a, b| {
        a.code
            .cmp(&b.code)
            .then_with(|| b.weight.cmp(&a.weight))
            .then_with(|| a.text.cmp(&b.text))
    });

    atomic_write(path, |w| {
        writeln!(
            w,
            "# Rime dictionary - WindInput 五笔扩展词库 ({})",
            cat.suffix()
        )?;
        writeln!(
            w,
            "# 来源: WindInputDicts 扩展词与 emoji/english/symbols，由 gen_dict 按字符类型拆分"
        )?;
        writeln!(w, "# 生成: {version}")?;
        writeln!(w, "---")?;
        writeln!(w, "name: {name}")?;
        writeln!(w, "version: \"{version}\"")?;
        for line in SORT_NOTE {
            writeln!(w, "{line}")?;
        }
        writeln!(w, "use_preset_vocabulary: false")?;
        writeln!(w, "columns:")?;
        writeln!(w, "  - code")?;
        writeln!(w, "  - text")?;
        writeln!(w, "  - weight")?;
        writeln!(w, "...")?;
        for e in entries.iter() {
            writeln!(w, "{}\t{}\t{}", e.code, e.text, e.weight)?;
        }
        Ok(())
    })
}

/// 写出被过滤条目清单（供人工复核过滤规则是否误伤）。
pub fn write_dropped(path: &Path, dropped: &[(&'static str, Entry)]) -> anyhow::Result<()> {
    let mut sorted: Vec<&(&str, Entry)> = dropped.iter().collect();
    sorted.sort_by(|a, b| a.0.cmp(b.0).then_with(|| a.1.code.cmp(&b.1.code)));

    atomic_write(path, |w| {
        writeln!(w, "reason\tcode\ttext\torig_weight")?;
        for (reason, e) in sorted {
            // text 里的 TAB 会破坏 TSV 列对齐
            let text = e.text.replace('\t', " ");
            writeln!(w, "{reason}\t{}\t{text}\t{}", e.code, e.weight)?;
        }
        Ok(())
    })
}

pub fn write_conflict_report(path: &Path, conflicts: &[Conflict]) -> anyhow::Result<()> {
    atomic_write(path, |w| {
        writeln!(
            w,
            "conflict_type\tchar\tshort_code\tlong_code\tcount\ttop_candidates"
        )?;
        for c in conflicts {
            let top = if c.top_candidates.is_empty() {
                "-".to_string()
            } else {
                c.top_candidates
                    .iter()
                    .map(|t| format!("{}({})", t.text, t.weight))
                    .collect::<Vec<_>>()
                    .join(" > ")
            };
            writeln!(
                w,
                "{}\t{}\t{}\t{}\t{}\t{top}",
                c.kind, c.char_text, c.short_code, c.long_code, c.candidates_count
            )?;
        }
        Ok(())
    })
}

/// 写出降权待处理报告：仅含有竞争候选的 full4 冲突，带调参所需的评估列。
///
/// 传入的应是**降权前**的冲突快照——降权后的权重已经是调整结果，拿它调参会自我循环。
pub fn write_demotion_report(path: &Path, conflicts: &[Conflict]) -> anyhow::Result<()> {
    let demotions: Vec<&Conflict> = conflicts
        .iter()
        .filter(|c| {
            (c.kind == "level2_full4" || c.kind == "level3_full4") && c.candidates_count > 1
        })
        .collect();
    if demotions.is_empty() {
        return Ok(());
    }

    atomic_write(path, |w| {
        writeln!(
            w,
            "type\tchar\tshort\tlong\tchar_wt\t2nd\t2nd_wt\t2nd_is_char\tgap\tcount\ttop_candidates"
        )?;
        for c in demotions {
            if c.top_candidates.len() < 2 {
                continue;
            }
            let top = &c.top_candidates[0];
            let second = &c.top_candidates[1];
            let gap = top.weight - second.weight;
            let is_char = if second.text.chars().take(2).count() == 1 {
                "Y"
            } else {
                "N"
            };
            let tops = c
                .top_candidates
                .iter()
                .take(10)
                .map(|t| format!("{}({})", t.text, t.weight))
                .collect::<Vec<_>>()
                .join(" > ");
            writeln!(
                w,
                "{}\t{}\t{}\t{}\t{}\t{}\t{}\t{is_char}\t{gap}\t{}\t{tops}",
                c.kind,
                c.char_text,
                c.short_code,
                c.long_code,
                top.weight,
                second.text,
                second.weight,
                c.candidates_count
            )?;
        }
        Ok(())
    })
}

/// 写出候选顺序变化报告：上游原序 vs 产物最终序。
///
/// 第一列 `against_upstream` 是判读的入口——`Y` 表示上游用不同的优先级明确安排过次序
/// 而我们把它翻了过来；`N` 表示上游整组同档、没表过态，换首选无所谓对错。
/// 不分这两档就只剩一个「多少个首选变了」的大数字，指导不了任何修正。
pub fn write_order_report(
    path: &Path,
    changes: &[Change],
    summary: &Summary,
) -> anyhow::Result<()> {
    atomic_write(path, |w| {
        writeln!(w, "# 候选顺序变化: 源数据（WindInputDicts）→ gen_dict 产物")?;
        writeln!(
            w,
            "# 可比码={} 顺序变化={} 首选变化={} 其中违逆上游明确优先级={}",
            summary.comparable,
            summary.order_changed,
            summary.top_changed,
            summary.top_changed_against_upstream
        )?;
        writeln!(
            w,
            "# up_order 括号内是上游原始优先级(10/20/…/60)，gen_order 括号内是产物最终权重"
        )?;
        writeln!(
            w,
            "against_upstream\ttop_changed\tcause\tcode\tn\tup_top\tup_prio\tgen_top\tgen_prio\tgen_wt\tup_freq\tgen_freq\tup_order\tgen_order"
        )?;
        for c in changes {
            let yn = |b: bool| if b { "Y" } else { "N" };
            writeln!(
                w,
                "{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}",
                yn(c.upstream_had_opinion),
                yn(c.top_changed),
                c.cause,
                c.code,
                c.count,
                c.up_top,
                c.up_top_priority,
                c.gen_top,
                c.gen_top_priority,
                c.gen_top_weight,
                c.up_top_freq,
                c.gen_top_freq,
                c.up_order.join(" > "),
                c.gen_order.join(" > "),
            )?;
        }
        Ok(())
    })
}

/// 写出生僻字词库：单独成库、默认关闭，权重一律为 1，与主库同码时恒排在后面。
///
/// 不经词频赋权：这些字在 unigram 里几乎都查不到，赋权只会得到同一个保底值。
pub fn write_rare_dict(path: &Path, entries: &[Entry], version: &str) -> anyhow::Result<()> {
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .and_then(|n| n.strip_suffix(".dict.yaml"))
        .unwrap_or("rare");
    atomic_write(path, |w| {
        writeln!(w, "# Rime dictionary")?;
        writeln!(w, "# encoding: utf-8")?;
        writeln!(w, "#")?;
        writeln!(
            w,
            "# WindInput 五笔86 生僻字（GB18030-2000 中 GBK 与通规表以外的字）"
        )?;
        writeln!(w, "# 来源: WindInputDicts schemes/wubi86/chars/gb18030")?;
        writeln!(w, "# 生成: wind-tools/gen_dict  版本: {version}")?;
        writeln!(w, "---")?;
        writeln!(w, "name: {name}")?;
        writeln!(w, "version: \"{version}\"")?;
        for line in SORT_NOTE {
            writeln!(w, "{line}")?;
        }
        writeln!(w, "columns:")?;
        writeln!(w, "  - code")?;
        writeln!(w, "  - text")?;
        writeln!(w, "  - weight")?;
        writeln!(w, "...")?;
        for e in entries {
            writeln!(w, "{}\t{}\t1", e.code, e.text)?;
        }
        Ok(())
    })
}

/// 写出行政区域词库：按源文件原序（行序即行政区划层级），保留 `##` 分组行与行政代码列。
///
/// 不声明 `columns:`：rime 缺省列序 text/code/weight，第 4 列行政代码只作注释。
pub fn write_district_dict(
    path: &Path,
    rows: &[crate::source::DistrictRow],
    version: &str,
) -> anyhow::Result<()> {
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .and_then(|n| n.strip_suffix(".dict.yaml"))
        .unwrap_or("district");
    atomic_write(path, |w| {
        writeln!(w, "# Rime dictionary")?;
        writeln!(w, "# encoding: utf-8")?;
        writeln!(w, "#")?;
        writeln!(w, "# WindInput 五笔86 行政区域词库（省市县区）")?;
        writeln!(
            w,
            "# 来源: WindInputDicts words/district，编码按五笔86规则生成"
        )?;
        writeln!(w, "# 生成: wind-tools/gen_dict  版本: {version}")?;
        writeln!(w, "---")?;
        writeln!(w, "name: {name}")?;
        writeln!(w, "version: \"{version}\"")?;
        writeln!(w, "dict_grouped: true")?;
        for line in SORT_NOTE {
            writeln!(w, "{line}")?;
        }
        writeln!(w, "...")?;
        for r in rows {
            if r.code.is_empty() {
                writeln!(w, "{}", r.text)?;
            } else {
                let line = format!("{}\t{}\t{}\t{}", r.text, r.code, r.weight, r.comment);
                writeln!(w, "{}", line.trim_end_matches('\t'))?;
            }
        }
        Ok(())
    })
}

// ── 版本日期 ──────────────────────────────────────────

/// 当前 UTC 日期，`YYYY-MM-DD`。
///
/// 用 UTC 而非本地时区，是为了让同一份源数据在任何机器上都得到相同的版本戳——
/// 这个字符串会写进词库头部，跨时区的本地日期会造成无意义的产物差异。
/// 需要精确复现历史产物时用 `--version-date` 显式指定。
pub fn today_utc() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let (y, m, d) = civil_from_days(secs.div_euclid(86_400));
    format!("{y:04}-{m:02}-{d:02}")
}

/// days-since-epoch → (年, 月, 日)，Howard Hinnant 的 civil_from_days。
fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097; // [0, 146096]
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365; // [0, 399]
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100); // [0, 365]
    let mp = (5 * doy + 2) / 153; // [0, 11]
    let d = doy - (153 * mp + 2) / 5 + 1; // [1, 31]
    let m = if mp < 10 { mp + 3 } else { mp - 9 }; // [1, 12]
    (if m <= 2 { y + 1 } else { y }, m, d)
}

#[cfg(test)]
#[path = "writer_tests.rs"]
mod tests;
