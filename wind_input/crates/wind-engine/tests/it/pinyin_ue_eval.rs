//! n/l 后 `ue` 歧义（üe 与 `nu|e`）的定向评测：不是门禁，只产出可逐条比对的 TSV。
//!
//! 样本 = 词库里读音含 `lve`/`nve` 的词（按 u 打：`lue`，另按 v 打：`lve` 作对照），以及读音含
//! `lu|nu` 后紧跟元音起头音节（`e`/`ei`/`en`/`er`/`eng`）的词（按其扁平码打）。每条记界面序位次与前 3 候选。
//!
//! ```text
//! WIND_UE_EVAL_OUT=/tmp/ue_base.tsv cargo test -p wind-engine --test it pinyin_ue_eval:: -- --ignored --nocapture
//! ```
//!
//! 改前改后各跑一遍，`diff` 两份 TSV 即得失。依赖 `build_dev/data` 真实词库，缺失则跳过。

use std::path::{Path, PathBuf};

use wind_config::Config;
use wind_engine::EngineManager;

const UI_LIMIT: usize = 300;

fn data_dir() -> Option<PathBuf> {
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("..")
        .join("build_dev")
        .join("data");
    p.join("schemas/pinyin/cn_dicts/base.dict.yaml")
        .exists()
        .then_some(p)
}

fn read_dict(path: &Path, out: &mut Vec<(String, String, u64)>) {
    let Ok(raw) = std::fs::read_to_string(path) else {
        return;
    };
    let mut in_data = false;
    for line in raw.lines() {
        if !in_data {
            if line.trim() == "..." {
                in_data = true;
            }
            continue;
        }
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut it = line.split('\t');
        let (Some(text), Some(code)) = (it.next(), it.next()) else {
            continue;
        };
        let weight = it
            .next()
            .and_then(|w| w.trim().parse::<u64>().ok())
            .unwrap_or(0);
        out.push((text.to_string(), code.to_string(), weight));
    }
}

fn read_all_dicts(dir: &Path) -> Vec<(String, String, u64)> {
    let root = dir.join("schemas/pinyin");
    let mut out = Vec::new();
    let Ok(raw) = std::fs::read_to_string(root.join("rime_frost.dict.yaml")) else {
        return out;
    };
    let mut in_imports = false;
    for line in raw.lines() {
        if line.starts_with("import_tables:") {
            in_imports = true;
            continue;
        }
        if in_imports {
            let t = line.trim();
            if let Some(rest) = t.strip_prefix("- ") {
                let name = rest.split('#').next().unwrap_or("").trim();
                if !name.is_empty() {
                    let p = root.join(format!("{name}.dict.yaml"));
                    if p.exists() {
                        read_dict(&p, &mut out);
                    }
                }
            } else if !t.is_empty() && !t.starts_with('#') {
                break;
            }
        }
    }
    out
}

fn manager(dir: &Path) -> EngineManager {
    let mut cfg = Config::default();
    cfg.schema.available = vec!["pinyin".to_string()];
    cfg.schema.active = "pinyin".to_string();
    EngineManager::new(&cfg, Some(dir))
}

fn ui_candidates(mgr: &EngineManager, input: &str) -> Vec<wind_candidate::Candidate> {
    let mut c = mgr.convert_with("pinyin", input, UI_LIMIT).candidates;
    wind_candidate::drop_corrected_duplicates(&mut c);
    c.sort_by(|a, b| wind_candidate::candidate_display_order(a, b, false, false, input));
    let mut seen = std::collections::HashSet::new();
    c.retain(|x| seen.insert(x.text.clone()));
    wind_candidate::protect_top_from_corrected(&mut c, input.len());
    c
}

/// 读音里有 `lve`/`nve`，或 `lu`/`nu` 后紧跟 `e*` 音节。
fn is_ue_sample(syls: &[&str]) -> bool {
    syls.iter().enumerate().any(|(i, s)| {
        matches!(*s, "lve" | "nve")
            || (matches!(*s, "lu" | "nu") && syls.get(i + 1).is_some_and(|n| n.starts_with('e')))
    })
}

#[test]
#[ignore = "定向评测：依赖 build_dev 真实词库，用 --ignored 显式运行"]
fn pinyin_ue_eval() {
    let Some(dir) = data_dir() else {
        eprintln!("跳过：build_dev 拼音词库不存在");
        return;
    };
    let mgr = manager(&dir);
    let mut rows: Vec<(String, String, String)> = Vec::new(); // (typed, form, word)
    let mut seen = std::collections::HashSet::new();
    for (text, code, _w) in read_all_dicts(&dir) {
        let syls: Vec<&str> = code.split_whitespace().collect();
        if syls.is_empty()
            || syls.len() != text.chars().count()
            || !is_ue_sample(&syls)
            || !syls
                .iter()
                .all(|s| s.bytes().all(|b| b.is_ascii_lowercase()))
        {
            continue;
        }
        let flat = syls.concat();
        let u_typed = flat.replace("lve", "lue").replace("nve", "nue");
        for (typed, form) in [(u_typed, "u"), (flat, "v")] {
            if seen.insert((typed.clone(), text.clone())) {
                rows.push((typed, form.to_string(), text.clone()));
            }
        }
    }
    rows.sort();
    let mut out = String::new();
    for (typed, form, word) in &rows {
        let c = ui_candidates(&mgr, typed);
        let rank = c.iter().position(|x| &x.text == word).map_or(0, |p| p + 1);
        let top: Vec<&str> = c.iter().take(3).map(|x| x.text.as_str()).collect();
        out.push_str(&format!(
            "{typed}\t{form}\t{word}\t{rank}\t{}\n",
            top.join(",")
        ));
    }
    let path = std::env::var("WIND_UE_EVAL_OUT").unwrap_or_else(|_| "/tmp/ue_eval.tsv".into());
    std::fs::write(&path, out).unwrap();
    eprintln!("样本 {} 条 → {path}", rows.len());
}
