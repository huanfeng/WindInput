//! 细胞词库重注音评测：去掉拼音后重新注音，与原拼音比对。
//!
//! 跑法：`cargo test --release -p wind-engine --features eval --test pinyin_regen_eval -- --ignored --nocapture`；
//! 扫阈值时加环境变量 `WIND_PINYIN_COMMON_RATIO=<比例>`。指标：主读音命中率、任一读音命中率、
//! 平均读音数（见 docs/design/universal-dicts.md §6.5）。

use std::collections::{BTreeMap, HashSet};
use std::path::PathBuf;

use wind_config::Config;
use wind_engine::EngineManager;
use wind_engine::pinyin::generate::ReadingOptions;

fn norm(code: &str) -> String {
    code.split_whitespace()
        .map(|s| match s {
            "lue" => "lve",
            "nue" => "nve",
            x => x,
        })
        .collect::<Vec<_>>()
        .join(" ")
}

#[test]
#[ignore]
fn pinyin_regen_eval() {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../build_dev/data");
    let ext = dir.join("schemas/pinyin/ext");
    let Ok(rd) = std::fs::read_dir(&ext) else {
        eprintln!("跳过：{} 不存在", ext.display());
        return;
    };
    let mut cfg = Config::default();
    cfg.schema.available = vec!["pinyin".into()];
    cfg.schema.active = "pinyin".into();
    let mgr = EngineManager::new(&cfg, Some(&dir));
    let mut files: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
    files.sort();
    let (mut total, mut p_hit_off, mut p_hit_on, mut any_on, mut n_on) = (0, 0, 0, 0, 0);
    for f in files {
        let s = std::fs::read_to_string(&f).unwrap();
        let Some(body) = s.split("\n...\n").nth(1) else {
            continue;
        };
        let mut truth: BTreeMap<String, HashSet<String>> = BTreeMap::new();
        for line in body.lines() {
            let c: Vec<&str> = line.split('\t').collect();
            if c.len() < 2 || line.starts_with('#') || c[0].chars().count() < 2 {
                continue;
            }
            truth
                .entry(c[0].to_string())
                .or_default()
                .insert(norm(c[1]));
        }
        let words: Vec<&str> = truth.keys().map(String::as_str).collect();
        let off = mgr.generate_words_readings(
            "pinyin",
            &words,
            ReadingOptions {
                alternates: false,
                as_name: false,
            },
        );
        let on = mgr.generate_words_readings("pinyin", &words, ReadingOptions::default());
        let (mut a, mut b, mut c, mut d) = (0, 0, 0, 0);
        for (i, w) in words.iter().enumerate() {
            let t = &truth[*w];
            a += off[i].first().is_some_and(|r| t.contains(&norm(r))) as usize;
            b += on[i].first().is_some_and(|r| t.contains(&norm(r))) as usize;
            c += on[i].iter().any(|r| t.contains(&norm(r))) as usize;
            d += on[i].len();
        }
        let n = words.len().max(1);
        println!(
            "{:28} words={:6} primary={:5.2}% any={:5.2}% readings/word={:.2}",
            f.file_name().unwrap().to_string_lossy(),
            words.len(),
            100.0 * a as f64 / n as f64,
            100.0 * c as f64 / n as f64,
            d as f64 / n as f64
        );
        total += words.len();
        p_hit_off += a;
        p_hit_on += b;
        any_on += c;
        n_on += d;
    }
    let t = total.max(1) as f64;
    println!(
        "TOTAL words={total} primary(off)={:.2}% primary(on)={:.2}% any(on)={:.2}% readings/word={:.3}",
        100.0 * p_hit_off as f64 / t,
        100.0 * p_hit_on as f64 / t,
        100.0 * any_on as f64 / t,
        n_on as f64 / t
    );
    assert_eq!(p_hit_off, p_hit_on, "备选读音不得改变主读音");
}
