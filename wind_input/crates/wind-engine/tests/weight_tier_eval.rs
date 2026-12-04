//! 各方案权重档位锚点一览（`#[ignore]`）：
//! `cargo test --release -p wind-engine --test weight_tier_eval -- --ignored --nocapture`。

use std::path::PathBuf;

use wind_config::Config;
use wind_dict::weight_tier::{TIER_DEFAULT, TIER_MID, TIER_TOP};
use wind_engine::EngineManager;

#[test]
#[ignore]
fn weight_tier_overview() {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../build_dev/data");
    let ids = ["pinyin", "wubi86", "stroke"];
    let mut cfg = Config::default();
    cfg.schema.available = ids.iter().map(|s| s.to_string()).collect();
    cfg.schema.active = "pinyin".into();
    let mgr = EngineManager::new(&cfg, Some(&dir));
    for id in ids {
        let t0 = std::time::Instant::now();
        let t = mgr.weight_tier(id);
        let cold = t0.elapsed();
        let t1 = std::time::Instant::now();
        let _ = mgr.weight_tier(id);
        let warm = t1.elapsed();
        let Some(t) = t else {
            println!("{id:8} 无锚点");
            continue;
        };
        let pts: Vec<String> = [
            1,
            1000,
            TIER_DEFAULT,
            3000,
            TIER_MID,
            8000,
            TIER_TOP,
            12000,
            19999,
        ]
        .iter()
        .map(|x| format!("{x}→{}", t.to_scheme(*x)))
        .collect();
        println!(
            "{id:8} {} cold={cold:?} warm={warm:?}\n         {}",
            t.fingerprint(),
            pts.join(" ")
        );
    }
}

/// 拼音分库无权重词的缺省档评测：从未启用的细胞词库抽「主库打不出首选」的新词，写进
/// 无权重分库，看全拼输入时的名次；另抽主库高频双字词，看分库挂上后首选是否被换掉。
/// 扫档：`WIND_TIER_DEFAULT=<档位>`。
#[test]
#[ignore]
fn pinyin_lib_default_tier_eval() {
    use std::sync::Arc;
    let data = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../build_dev/data");
    let ext = data.join("schemas/pinyin/ext");
    let tmp = std::env::temp_dir().join(format!("wi-tier-eval-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).unwrap();
    let mut cfg = Config::default();
    cfg.schema.available = vec!["pinyin".into()];
    cfg.schema.active = "pinyin".into();
    let mk = |store: Arc<wind_store::Store>| {
        EngineManager::with_store_override(&cfg, Some(&data), Some(store), Some(tmp.join("ov")))
    };
    let top = |m: &EngineManager, input: &str| -> Vec<String> {
        m.convert_with("pinyin", input, 9)
            .candidates
            .into_iter()
            .map(|c| c.text)
            .collect()
    };

    // 抽样：每张细胞库取前若干条 2–4 字词
    let mut words: Vec<(String, String)> = Vec::new();
    for f in [
        "computer",
        "chess",
        "media",
        "animal",
        "music",
        "industry_product",
        "inputmethod",
    ] {
        let s = std::fs::read_to_string(ext.join(format!("{f}.dict.yaml"))).unwrap();
        let body = s.split("\n...\n").nth(1).unwrap_or("");
        for line in body.lines().filter(|l| !l.starts_with('#')).take(120) {
            let c: Vec<&str> = line.split('\t').collect();
            if c.len() >= 2 && (2..=4).contains(&c[0].chars().count()) {
                words.push((c[0].to_string(), c[1].replace(' ', "")));
            }
        }
    }
    let base_store = Arc::new(wind_store::Store::open(tmp.join("base.redb")).unwrap());
    let base = mk(base_store);
    let novel: Vec<&(String, String)> = words
        .iter()
        .filter(|(w, code)| top(&base, code).first() != Some(w))
        .collect();
    // 主库高频双字词：取主库前若干条
    let main = std::fs::read_to_string(data.join("schemas/pinyin/rime_frost.dict.yaml")).unwrap();
    let mut common: Vec<(i64, String, String)> = main
        .split("\n...\n")
        .nth(1)
        .unwrap_or("")
        .lines()
        .filter_map(|l| {
            let c: Vec<&str> = l.split('\t').collect();
            (c.len() >= 3 && c[0].chars().count() == 2).then(|| {
                (
                    c[2].parse().unwrap_or(0),
                    c[0].to_string(),
                    c[1].replace(' ', ""),
                )
            })
        })
        .collect();
    common.sort_by_key(|e| std::cmp::Reverse(e.0));
    common.truncate(2000);
    let base_top: Vec<Option<String>> = common
        .iter()
        .map(|(_, _, c)| top(&base, c).into_iter().next())
        .collect();

    let store = Arc::new(wind_store::Store::open(tmp.join("u.redb")).unwrap());
    let lib = wind_store::user_dicts::lib_path(store.user_text_dir(), "pinyin", "evalterms");
    std::fs::create_dir_all(lib.parent().unwrap()).unwrap();
    // 带拼音写入（空格分隔音节取原细胞库写法），不写权重
    let mut body = String::from("---\nname: 评测\n...\n");
    for f in [
        "computer",
        "chess",
        "media",
        "animal",
        "music",
        "industry_product",
        "inputmethod",
    ] {
        let s = std::fs::read_to_string(ext.join(format!("{f}.dict.yaml"))).unwrap();
        for line in s.split("\n...\n").nth(1).unwrap_or("").lines() {
            let c: Vec<&str> = line.split('\t').collect();
            if c.len() >= 2 && novel.iter().any(|(w, _)| w == c[0]) {
                body.push_str(&format!("{}\t{}\n", c[0], c[1]));
            }
        }
    }
    std::fs::write(&lib, body).unwrap();
    let m = mk(store);
    let (mut r1, mut r3, mut r9) = (0, 0, 0);
    for (w, code) in &novel {
        let t = top(&m, code);
        match t.iter().position(|x| x == w) {
            Some(0) => r1 += 1,
            Some(1..=2) => r3 += 1,
            Some(_) => r9 += 1,
            None => {}
        }
    }
    let n = novel.len().max(1) as f64;
    let changed = common
        .iter()
        .zip(&base_top)
        .filter(|((_, _, c), b)| top(&m, c).into_iter().next() != **b)
        .count();
    println!(
        "tier={} novel={} top1={:.1}% top3={:.1}% top9={:.1}% | common2000 首选被换={changed}",
        std::env::var("WIND_TIER_DEFAULT").unwrap_or_else(|_| "默认".into()),
        novel.len(),
        100.0 * r1 as f64 / n,
        100.0 * (r1 + r3) as f64 / n,
        100.0 * (r1 + r3 + r9) as f64 / n,
    );
    let _ = std::fs::remove_dir_all(&tmp);
}
