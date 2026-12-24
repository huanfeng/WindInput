//! 邻键纠错：真实词库上的行为用例与评测（设计见 docs/design/key-proximity-correction.md §6）。
//!
//! 行为用例随 `cargo test` 跑（缺 build_dev 词库时跳过）。评测是测量工具、默认 `#[ignore]`：
//!
//! ```text
//! cargo test -p wind-engine --test it proximity_eval::proximity_eval_report -- --ignored --nocapture
//! ```
//!
//! - `WIND_PROXIMITY_EVAL_N`    抽样词数（默认 1000，取自权重最高的 6000 个 2–4 字词）
//! - `WIND_PROXIMITY_EVAL_SEED` 随机种子（默认 20261224）
//!
//! 评测三组输入，逐档与关闭时对比界面序（同 `pinyin_eval` 的 `ui_candidates`）：
//! - 打对的全拼、打对的混合简拼（`zhge` / `zgeren` / `zgr`）：首选、首页是否被改动（误纠）；
//! - 按错一个邻键的全拼，分「错成非法拼写」「错成另一个合法音节」两类：目标词的首选 / 首页命中。

use std::collections::HashSet;
use std::time::Instant;

use wind_config::{Config, ConfigOverlay, ProximityStrength};
use wind_engine::EngineManager;
use wind_engine::proximity::{KeyGeometry, ProximityParams, Strength};

use super::pinyin_eval::{data_dir, read_all_dicts};

const PAGE: usize = 7;
const UI_LIMIT: usize = 300;

fn manager(dir: &std::path::Path, strength: Option<ProximityStrength>) -> EngineManager {
    let mut cfg = Config::default();
    cfg.schema.available = vec!["pinyin".to_string()];
    cfg.schema.active = "pinyin".to_string();
    cfg.mobile.correction.proximity = strength.is_some();
    if let Some(s) = strength {
        cfg.input.correction.proximity.strength = s;
    }
    EngineManager::with_store_override_overlay(&cfg, Some(dir), None, None, ConfigOverlay::Mobile)
}

fn ui(mgr: &EngineManager, input: &str) -> Vec<wind_candidate::Candidate> {
    let mut c = mgr.convert_with("pinyin", input, UI_LIMIT).candidates;
    wind_candidate::drop_corrected_duplicates(&mut c);
    c.sort_by(|a, b| wind_candidate::candidate_display_order(a, b, false, false, input));
    let mut seen = HashSet::new();
    c.retain(|x| seen.insert(x.text.clone()));
    wind_candidate::protect_top_from_corrected(&mut c, input.len());
    c
}

fn page(mgr: &EngineManager, input: &str) -> Vec<String> {
    ui(mgr, input)
        .into_iter()
        .take(PAGE)
        .map(|c| c.text)
        .collect()
}

/// 首页里吃满整串的候选：按错的串上，只吃掉前几个键的同文候选不算命中。
fn full_page(mgr: &EngineManager, input: &str) -> Vec<String> {
    ui(mgr, input)
        .into_iter()
        .take(PAGE)
        .map(|c| {
            if c.consumed_length == 0 || c.consumed_length >= input.len() {
                c.text
            } else {
                String::new()
            }
        })
        .collect()
}

// 移动端默认开：a 按成 s 的 `nihso` 出「你好」，带纠错标记；编码不改写。
#[test]
fn mobile_default_recalls_adjacent_key_typo() {
    let Some(dir) = data_dir() else {
        eprintln!("跳过：build_dev 拼音词库不存在");
        return;
    };
    let mut cfg = Config::default();
    cfg.schema.available = vec!["pinyin".to_string()];
    cfg.schema.active = "pinyin".to_string();
    let mgr = EngineManager::with_store_override_overlay(
        &cfg,
        Some(&dir),
        None,
        None,
        ConfigOverlay::Mobile,
    );
    let c = ui(&mgr, "nihso");
    let hit = c
        .iter()
        .take(PAGE)
        .find(|c| c.text == "你好")
        .expect("首页应有「你好」");
    assert!(hit.is_corrected);
    assert_eq!(hit.code, "nihso");
}

// 桌面默认关：同一串没有纠错候选，与没有这功能时一致。
#[test]
fn desktop_default_is_off() {
    let Some(dir) = data_dir() else {
        eprintln!("跳过：build_dev 拼音词库不存在");
        return;
    };
    let mut cfg = Config::default();
    cfg.schema.available = vec!["pinyin".to_string()];
    cfg.schema.active = "pinyin".to_string();
    let mgr = EngineManager::new(&cfg, Some(&dir));
    assert!(ui(&mgr, "nihso").iter().all(|c| !c.is_corrected));
}

// 打对的输入不受影响：全拼与常见简拼形态的首页逐条相同。
#[test]
fn clean_input_page_unchanged() {
    let Some(dir) = data_dir() else {
        eprintln!("跳过：build_dev 拼音词库不存在");
        return;
    };
    let off = manager(&dir, None);
    let on = manager(&dir, Some(ProximityStrength::Standard));
    for input in [
        "nihao",
        "zhongguo",
        "women",
        "shijian",
        "xianzai",
        "zhge",
        "wom",
        "bzd",
        "nh",
        "xihuan",
        "jintiantianqihenhao",
        "zenmeyang",
        "shenme",
    ] {
        assert_eq!(page(&off, input), page(&on, input), "{input}");
    }
}

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
}

fn env_u64(key: &str, default: u64) -> u64 {
    std::env::var(key)
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
}

struct Word {
    text: String,
    syls: Vec<String>,
}

fn initial(syl: &str) -> &str {
    ["zh", "ch", "sh"]
        .into_iter()
        .find(|i| syl.starts_with(i))
        .map_or(&syl[..1], |i| &syl[..i.len()])
}

#[derive(Default)]
struct Tally {
    n: usize,
    top: usize,
    page: usize,
}

impl Tally {
    fn add(&mut self, top: bool, page: bool) {
        self.n += 1;
        self.top += usize::from(top);
        self.page += usize::from(page);
    }

    fn line(&self) -> String {
        let pct = |x: usize| 100.0 * x as f64 / self.n.max(1) as f64;
        format!(
            "{:>5} 条  首选 {:>6.2}%  首页 {:>6.2}%",
            self.n,
            pct(self.top),
            pct(self.page)
        )
    }
}

#[test]
#[ignore]
fn proximity_eval_report() {
    let Some(dir) = data_dir() else {
        eprintln!("跳过：build_dev 拼音词库不存在");
        return;
    };
    let n = env_u64("WIND_PROXIMITY_EVAL_N", 1000) as usize;
    let mut rng = Rng(env_u64("WIND_PROXIMITY_EVAL_SEED", 20_261_224));

    let mut raw = read_all_dicts(&dir);
    raw.sort_by(|a, b| b.2.cmp(&a.2).then(a.0.cmp(&b.0)));
    let mut seen = HashSet::new();
    let mut pool: Vec<Word> = raw
        .into_iter()
        .filter_map(|(text, code, _)| {
            let syls: Vec<String> = code.split(' ').map(str::to_string).collect();
            let chars = text.chars().count();
            let ok = (2..=4).contains(&chars)
                && chars == syls.len()
                && syls
                    .iter()
                    .all(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_lowercase()))
                && seen.insert(text.clone());
            ok.then_some(Word { text, syls })
        })
        .take(6000)
        .collect();
    for i in (1..pool.len()).rev() {
        pool.swap(i, (rng.next() % (i as u64 + 1)) as usize);
    }
    pool.truncate(n);

    // 噪声模型与被测档位无关：一律用触屏几何标准半径的邻键。
    let noise = KeyGeometry::qwerty_touch().neighbors(&ProximityParams::preset(Strength::Standard));
    let valid: HashSet<&str> = wind_engine::pinyin::syllable::STANDARD_SYLLABLES
        .iter()
        .copied()
        .collect();

    // (目标词, 击键串)
    let mut clean_full = Vec::new();
    let mut clean_abbrev = Vec::new();
    let mut noisy_illegal = Vec::new();
    let mut noisy_legal = Vec::new();
    for w in &pool {
        clean_full.push((w.text.clone(), w.syls.concat()));
        let inits: Vec<&str> = w.syls.iter().map(|s| initial(s)).collect();
        let last = w.syls.len() - 1;
        clean_abbrev.push((w.text.clone(), w.syls[0].clone() + &inits[1..].concat()));
        clean_abbrev.push((w.text.clone(), inits[..last].concat() + &w.syls[last]));
        clean_abbrev.push((w.text.clone(), inits.concat()));

        let si = (rng.next() % w.syls.len() as u64) as usize;
        let syl = &w.syls[si];
        let at = (rng.next() % syl.len() as u64) as usize;
        let c = syl.as_bytes()[at] as char;
        let near: Vec<char> = noise.of(c).collect();
        if near.is_empty() {
            continue;
        }
        let sub = near[(rng.next() % near.len() as u64) as usize];
        let wrong = format!("{}{sub}{}", &syl[..at], &syl[at + 1..]);
        let mut syls = w.syls.clone();
        let legal = valid.contains(wrong.as_str());
        syls[si] = wrong;
        if legal {
            noisy_legal.push((w.text.clone(), syls.concat()));
        } else {
            noisy_illegal.push((w.text.clone(), syls.concat()));
        }
    }

    let off = manager(&dir, None);
    let configs = [
        ("关闭", None),
        ("保守", Some(ProximityStrength::Conservative)),
        ("标准", Some(ProximityStrength::Standard)),
        ("积极", Some(ProximityStrength::Aggressive)),
    ];
    for (name, strength) in configs {
        let mgr = manager(&dir, strength);
        println!("\n== {name} ==");
        for (label, set) in [("打对·全拼", &clean_full), ("打对·简拼", &clean_abbrev)] {
            let (mut hit, mut same) = (Tally::default(), Tally::default());
            let t = Instant::now();
            for (text, input) in set {
                let p = page(&mgr, input);
                hit.add(p.first() == Some(text), p.contains(text));
                let base = page(&off, input);
                same.add(p.first() == base.first(), p == base);
            }
            let ms = t.elapsed().as_secs_f64() * 1000.0 / (2 * set.len()).max(1) as f64;
            println!("{label}  命中 {}", hit.line());
            println!("{label}  与关闭相同 {}  （均 {ms:.2} ms/次）", same.line());
        }
        for (label, set) in [
            ("按错·非法拼写", &noisy_illegal),
            ("按错·合法音节", &noisy_legal),
        ] {
            let mut hit = Tally::default();
            for (text, input) in set {
                let p = full_page(&mgr, input);
                hit.add(p.first() == Some(text), p.contains(text));
            }
            println!("{label}  命中 {}", hit.line());
        }
    }
}
