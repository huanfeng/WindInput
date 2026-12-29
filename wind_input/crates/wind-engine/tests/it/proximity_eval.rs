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

// 宿主报了自定义布局：邻键错拼跟着它走。字母序排布里 a 的下方是 k（QWERTY 里不相邻），
// `nihko` 出「你好」；原先靠 QWERTY 邻键的 `nihso` 不再纠。只是换了尺寸的同一布局不受影响。
#[test]
fn host_layout_drives_typo_table() {
    let Some(dir) = data_dir() else {
        eprintln!("跳过：build_dev 拼音词库不存在");
        return;
    };
    let mgr = manager(&dir, Some(ProximityStrength::Standard));
    let corrected = |input: &str| {
        ui(&mgr, input)
            .iter()
            .any(|c| c.text == "你好" && c.is_corrected)
    };
    assert!(corrected("nihso") && !corrected("nihko"));

    let scaled = KeyGeometry::new(
        KeyGeometry::qwerty_touch()
            .keys()
            .iter()
            .map(|k| wind_engine::proximity::KeyBox {
                chars: k.chars.clone(),
                cx: k.cx * 108.0,
                cy: k.cy * 158.0 + 40.0,
                w: 108.0,
                h: 158.0,
            })
            .collect(),
    );
    mgr.set_key_geometry(Some(scaled));
    assert!(corrected("nihso") && !corrected("nihko"));

    mgr.set_key_geometry(Some(KeyGeometry::from_rows(&[
        (0.0, "abcdefghij"),
        (0.0, "klmnopqrs"),
        (0.0, "tuvwxyz"),
    ])));
    assert!(corrected("nihko") && !corrected("nihso"));

    // 切到没有字母键的层（清除几何）不把错拼表换回去
    mgr.set_key_geometry(None);
    assert!(corrected("nihko") && !corrected("nihso"));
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

// ---------------------------------------------------------------- 漏键 / 多键

fn slip_manager(dir: &std::path::Path, strength: ProximityStrength, slips: bool) -> EngineManager {
    let mut cfg = Config::default();
    cfg.schema.available = vec!["pinyin".to_string()];
    cfg.schema.active = "pinyin".to_string();
    cfg.input.correction.proximity.strength = strength;
    cfg.input.correction.proximity.slips = slips;
    EngineManager::with_store_override_overlay(&cfg, Some(dir), None, None, ConfigOverlay::Mobile)
}

// 多按、少按一个键（标准档）：`zhongguuo`（u 按了两下）、`zhogguo`（漏了 n）按纠正后的出候选，
// 带纠错标记；开关关掉后不纠。打对的串开关前后逐条相同。
#[test]
fn slips_recall_extra_and_missing_key() {
    let Some(dir) = data_dir() else {
        eprintln!("跳过：build_dev 拼音词库不存在");
        return;
    };
    let on = slip_manager(&dir, ProximityStrength::Standard, true);
    let off = slip_manager(&dir, ProximityStrength::Standard, false);
    for (input, want) in [("zhongguuo", "中国"), ("zhogguo", "中国")] {
        let hit = |m: &EngineManager| {
            ui(m, input)
                .iter()
                .take(PAGE)
                .any(|c| c.text == want && c.is_corrected)
        };
        assert!(hit(&on), "{input} 应纠出「{want}」：{:?}", page(&on, input));
        assert!(!hit(&off), "{input} 关着时不该纠");
    }
    for clean in [
        "nihao", "zhongguo", "zhben", "je", "jnian", "xian", "fangan",
    ] {
        assert_eq!(page(&on, clean), page(&off, clean), "{clean}");
    }
}

/// 漏键 / 多键评测：同 [`proximity_eval_report`] 的取样，逐档比较开关前后。
///
/// ```text
/// cargo test -p wind-engine --test it proximity_eval::slip_eval_report -- --ignored --nocapture
/// ```
#[test]
#[ignore]
fn slip_eval_report() {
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
    let noise = KeyGeometry::qwerty_touch().neighbors(&ProximityParams::preset(Strength::Standard));

    let mut clean_full = Vec::new();
    let mut clean_abbrev = Vec::new();
    let mut omitted = Vec::new();
    let mut doubled = Vec::new();
    let mut grazed = Vec::new();
    for w in &pool {
        let full = w.syls.concat();
        clean_full.push((w.text.clone(), full.clone()));
        let inits: Vec<&str> = w.syls.iter().map(|s| initial(s)).collect();
        let last = w.syls.len() - 1;
        clean_abbrev.push((w.text.clone(), w.syls[0].clone() + &inits[1..].concat()));
        clean_abbrev.push((w.text.clone(), inits[..last].concat() + &w.syls[last]));
        clean_abbrev.push((w.text.clone(), inits.concat()));

        // 噪声加在整串上（不限音节内），位置随机。
        let at = (rng.next() % full.len() as u64) as usize;
        omitted.push((
            w.text.clone(),
            format!("{}{}", &full[..at], &full[at + 1..]),
        ));
        let c = full.as_bytes()[at] as char;
        doubled.push((w.text.clone(), format!("{}{c}{}", &full[..at], &full[at..])));
        let near: Vec<char> = noise.of(c).collect();
        if !near.is_empty() {
            let x = near[(rng.next() % near.len() as u64) as usize];
            // 蹭到的键可能先于、也可能后于本该按的键
            let pos = at + (rng.next() % 2) as usize;
            grazed.push((
                w.text.clone(),
                format!("{}{x}{}", &full[..pos], &full[pos..]),
            ));
        }
    }

    for strength in [ProximityStrength::Standard, ProximityStrength::Aggressive] {
        let off = slip_manager(&dir, strength, false);
        let on = slip_manager(&dir, strength, true);
        println!("\n== {strength:?} ==");
        for (label, set) in [("打对·全拼", &clean_full), ("打对·简拼", &clean_abbrev)] {
            let mut same = Tally::default();
            let t = Instant::now();
            for (_, input) in set {
                let (p, base) = (page(&on, input), page(&off, input));
                same.add(p.first() == base.first(), p == base);
            }
            let ms = t.elapsed().as_secs_f64() * 1000.0 / (2 * set.len()).max(1) as f64;
            println!(
                "{label}  开关前后相同 {}  （均 {ms:.2} ms/次）",
                same.line()
            );
        }
        for (label, set) in [
            ("漏一键", &omitted),
            ("重复一键", &doubled),
            ("蹭到邻键", &grazed),
        ] {
            let (mut a, mut b) = (Tally::default(), Tally::default());
            for (text, input) in set {
                let p = full_page(&off, input);
                a.add(p.first() == Some(text), p.contains(text));
                let p = full_page(&on, input);
                b.add(p.first() == Some(text), p.contains(text));
            }
            println!("{label}  关 {}\n{label}  开 {}", a.line(), b.line());
        }
    }
}

// ---------------------------------------------------------------- 触点

/// 按键框判定：含触点的键，都不含时取中心最近的。
fn hit_key(g: &KeyGeometry, x: f32, y: f32) -> usize {
    let keys = g.keys();
    keys.iter()
        .position(|k| (x - k.cx).abs() <= k.w / 2.0 && (y - k.cy).abs() <= k.h / 2.0)
        .unwrap_or_else(|| {
            (0..keys.len())
                .min_by(|&a, &b| {
                    let d = |k: &wind_engine::proximity::KeyBox| (x - k.cx).hypot(y - k.cy);
                    d(&keys[a]).total_cmp(&d(&keys[b]))
                })
                .unwrap_or(0)
        })
}

/// 逐键按下 `taps`（名义字符与触点），每键转换一次，返回最后一次的界面序候选。
fn type_touches(
    mgr: &EngineManager,
    taps: &[(char, f32, f32)],
) -> (String, Vec<wind_candidate::Candidate>) {
    let mut buf = String::new();
    let mut last = Vec::new();
    for &(ch, x, y) in taps {
        mgr.note_touch(ch, x, y);
        buf.push(ch);
        let mut c = mgr.convert(&buf, UI_LIMIT).candidates;
        wind_candidate::drop_corrected_duplicates(&mut c);
        c.sort_by(|a, b| wind_candidate::candidate_display_order(a, b, false, false, &buf));
        let mut seen = HashSet::new();
        c.retain(|x| seen.insert(x.text.clone()));
        wind_candidate::protect_top_from_corrected(&mut c, buf.len());
        last = c;
    }
    (buf, last)
}

fn center(g: &KeyGeometry, c: char) -> (f32, f32) {
    let k = &g.keys()[g.key_of(c).unwrap()];
    (k.cx, k.cy)
}

fn touch_manager(dir: &std::path::Path, on: bool) -> (EngineManager, KeyGeometry) {
    let mgr = manager(dir, on.then_some(ProximityStrength::Standard));
    let g = KeyGeometry::qwerty_touch();
    mgr.set_key_geometry(Some(g.clone()));
    (mgr, g)
}

// 想打 hao、h 按偏到 g 键靠 h 的边上：`gao` 的候选里出「好」（带纠错标记），「高」仍在。
#[test]
fn touch_near_border_recalls_neighbor_key_word() {
    let Some(dir) = data_dir() else {
        eprintln!("跳过：build_dev 拼音词库不存在");
        return;
    };
    let (mgr, g) = touch_manager(&dir, true);
    let (gx, gy) = center(&g, 'g');
    let (ax, ay) = center(&g, 'a');
    let (ox, oy) = center(&g, 'o');
    let (buf, c) = type_touches(&mgr, &[('g', gx + 0.45, gy), ('a', ax, ay), ('o', ox, oy)]);
    assert_eq!(buf, "gao");
    let page: Vec<&wind_candidate::Candidate> = c.iter().take(PAGE).collect();
    let hao = page
        .iter()
        .find(|c| c.text == "好")
        .expect("首页应有「好」");
    assert!(hao.is_corrected);
    assert_eq!(hao.code, "gao");
    assert_eq!(
        hao.meta.learn_code.as_ref().map(|c| c.0.as_str()),
        Some("hao")
    );
    assert!(page.iter().any(|c| c.text == "高" && !c.is_corrected));
}

// 同一串、每个键都按在键中心：没有任何纠错候选，与不报触点时逐条相同。
#[test]
fn centered_touches_change_nothing() {
    let Some(dir) = data_dir() else {
        eprintln!("跳过：build_dev 拼音词库不存在");
        return;
    };
    let (mgr, g) = touch_manager(&dir, true);
    let taps: Vec<(char, f32, f32)> = "gaoxing"
        .chars()
        .map(|c| {
            let (x, y) = center(&g, c);
            (c, x, y)
        })
        .collect();
    let (_, c) = type_touches(&mgr, &taps);
    assert!(c.iter().all(|c| !c.is_corrected));
    let texts: Vec<String> = c.into_iter().take(PAGE).map(|c| c.text).collect();
    assert_eq!(texts, page(&manager(&dir, None), "gaoxing"));
}

// 邻键纠错关着时报触点也不起作用。
#[test]
fn touch_is_inert_when_disabled() {
    let Some(dir) = data_dir() else {
        eprintln!("跳过：build_dev 拼音词库不存在");
        return;
    };
    let (mgr, g) = touch_manager(&dir, false);
    let (gx, gy) = center(&g, 'g');
    let (ax, ay) = center(&g, 'a');
    let (ox, oy) = center(&g, 'o');
    let (_, c) = type_touches(&mgr, &[('g', gx + 0.45, gy), ('a', ax, ay), ('o', ox, oy)]);
    assert!(c.iter().all(|c| !c.is_corrected));
}

/// 一条合成样本：目标词、逐键的（名义键, x, y）、是否有键落到了别的键上。
type TouchSample = (String, Vec<(char, f32, f32)>, bool);

/// 合成触点评测：每个键的触点按二维高斯撒在目标键中心周围（标准差 `sigma` 个键宽 / 键高），
/// 名义键取按键框判定的结果，逐键报触点并转换。比较开 / 关触点纠错时目标词的首选与首页命中。
///
/// ```text
/// cargo test -p wind-engine --test it proximity_eval::touch_eval_report -- --ignored --nocapture
/// ```
#[test]
#[ignore]
fn touch_eval_report() {
    let Some(dir) = data_dir() else {
        eprintln!("跳过：build_dev 拼音词库不存在");
        return;
    };
    let n = env_u64("WIND_PROXIMITY_EVAL_N", 1000) as usize;
    let seed = env_u64("WIND_PROXIMITY_EVAL_SEED", 20_261_224);
    let mut rng = Rng(seed);
    let mut raw = read_all_dicts(&dir);
    raw.sort_by(|a, b| b.2.cmp(&a.2).then(a.0.cmp(&b.0)));
    let mut seen = HashSet::new();
    let mut pool: Vec<(String, String)> = raw
        .into_iter()
        .filter_map(|(text, code, _)| {
            let input: String = code.split(' ').collect();
            let chars = text.chars().count();
            let ok = (2..=4).contains(&chars)
                && chars == code.split(' ').count()
                && input.bytes().all(|b| b.is_ascii_lowercase())
                && seen.insert(text.clone());
            ok.then_some((text, input))
        })
        .take(6000)
        .collect();
    for i in (1..pool.len()).rev() {
        pool.swap(i, (rng.next() % (i as u64 + 1)) as usize);
    }
    pool.truncate(n);

    let g = KeyGeometry::qwerty_touch();
    let gauss = |rng: &mut Rng| {
        let u = |r: &mut Rng| ((r.next() >> 11) as f64 + 1.0) / (1u64 << 53) as f64;
        let (a, b) = (u(rng), u(rng));
        ((-2.0 * a.ln()).sqrt() * (std::f64::consts::TAU * b).cos()) as f32
    };
    for sigma in [0.20f32, 0.30, 0.40] {
        let mut rng = Rng(seed ^ sigma.to_bits() as u64);
        let samples: Vec<TouchSample> = pool
            .iter()
            .map(|(text, input)| {
                let mut wrong = false;
                let taps = input
                    .chars()
                    .map(|c| {
                        let (cx, cy) = center(&g, c);
                        let (x, y) = (cx + gauss(&mut rng) * sigma, cy + gauss(&mut rng) * sigma);
                        let ch = g.keys()[hit_key(&g, x, y)].chars.chars().next().unwrap();
                        wrong |= ch != c;
                        (ch, x, y)
                    })
                    .collect();
                (text.clone(), taps, wrong)
            })
            .collect();
        let miss = samples.iter().filter(|s| s.2).count();
        let keys: usize = samples.iter().map(|s| s.1.len()).sum();
        println!(
            "\n== 触点标准差 {sigma:.2} 键：{} 词里 {miss} 个至少按错一键 ==",
            samples.len()
        );
        for (name, on) in [("关", false), ("开", true)] {
            let (mgr, _) = touch_manager(&dir, on);
            let (mut all, mut clean, mut noisy) =
                (Tally::default(), Tally::default(), Tally::default());
            let t = Instant::now();
            for (text, taps, wrong) in &samples {
                let (buf, c) = type_touches(&mgr, taps);
                let p: Vec<&str> = c
                    .iter()
                    .take(PAGE)
                    .filter(|c| c.consumed_length == 0 || c.consumed_length >= buf.len())
                    .map(|c| c.text.as_str())
                    .collect();
                let top = c.first().is_some_and(|c| c.text == *text);
                let hit = (top, p.contains(&text.as_str()));
                all.add(hit.0, hit.1);
                if *wrong {
                    noisy.add(hit.0, hit.1);
                } else {
                    clean.add(hit.0, hit.1);
                }
            }
            let ms = t.elapsed().as_secs_f64() * 1000.0 / keys.max(1) as f64;
            println!("{name}  全部   {}  （均 {ms:.2} ms/键）", all.line());
            println!("{name}  全按对 {}", clean.line());
            println!("{name}  有按错 {}", noisy.line());
        }
    }
}

// 个性化落点：总是偏右 0.3 个键宽按的用户。一开始 g 键上这样的落点被当成偏向 h（`gao` 出
// 「好」）；打过一阵之后模型学到了这个偏移，同样的落点算按在正中，不再纠。关掉开关则不学。
#[test]
fn adaptive_offset_learns_habitual_bias() {
    let Some(dir) = data_dir() else {
        eprintln!("跳过：build_dev 拼音词库不存在");
        return;
    };
    let run = |adaptive: bool| {
        let mut cfg = Config::default();
        cfg.schema.available = vec!["pinyin".to_string()];
        cfg.schema.active = "pinyin".to_string();
        cfg.input.correction.proximity.adaptive = adaptive;
        let mgr = EngineManager::with_store_override_overlay(
            &cfg,
            Some(&dir),
            None,
            None,
            ConfigOverlay::Mobile,
        );
        let g = KeyGeometry::qwerty_touch();
        mgr.set_key_geometry(Some(g.clone()));
        let word = |w: &str| {
            let taps: Vec<(char, f32, f32)> = w
                .chars()
                .map(|c| {
                    let (cx, cy) = center(&g, c);
                    (c, cx + 0.3, cy)
                })
                .collect();
            type_touches(&mgr, &taps).1
        };
        let has_hao = |c: &[wind_candidate::Candidate]| c.iter().take(PAGE).any(|c| c.text == "好");
        let before = has_hao(&word("gao"));
        for _ in 0..40 {
            for w in ["women", "shijie", "gao", "dajia", "xianzai"] {
                word(w);
            }
        }
        (before, has_hao(&word("gao")))
    };
    assert_eq!(run(true), (true, false), "学到偏移后同样的落点不再纠");
    assert_eq!(run(false), (true, true), "开关关着不学");
}

// 模型存盘后重启仍在：设了存盘路径、打够一批之后文件出现；新开的管理器读回它，
// 第一个词就按学到的偏移判。清空后回到没学过的样子。
#[test]
fn adaptive_offset_survives_restart() {
    let Some(dir) = data_dir() else {
        eprintln!("跳过：build_dev 拼音词库不存在");
        return;
    };
    let path = std::env::temp_dir().join(format!("wind_touch_model_{}.txt", std::process::id()));
    let _ = std::fs::remove_file(&path);
    let g = KeyGeometry::qwerty_touch();
    let open = || {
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
        mgr.set_key_geometry(Some(g.clone()));
        mgr.set_touch_model_path(Some(path.clone()));
        mgr
    };
    let word = |mgr: &EngineManager, w: &str| {
        let taps: Vec<(char, f32, f32)> = w
            .chars()
            .map(|c| {
                let (cx, cy) = center(&g, c);
                (c, cx + 0.3, cy)
            })
            .collect();
        type_touches(mgr, &taps)
            .1
            .iter()
            .take(PAGE)
            .any(|c| c.text == "好")
    };
    let first = open();
    assert!(word(&first, "gao"));
    for _ in 0..40 {
        for w in ["women", "shijie", "gao", "dajia", "xianzai"] {
            word(&first, w);
        }
    }
    assert!(path.is_file(), "打够一批后应已存盘");
    drop(first);
    let second = open();
    assert!(!word(&second, "gao"), "重启后第一个词就用上学到的偏移");

    // 清空：样本数归零、文件删掉，同样的落点又被当成按偏；再清一次（文件已不在）不报错。
    assert!(second.touch_model_samples() > 0);
    assert!(second.clear_touch_model().unwrap() > 0);
    assert_eq!(second.touch_model_samples(), 0);
    assert!(!path.exists());
    assert!(word(&second, "gao"));
    assert!(second.clear_touch_model().is_ok());
    let _ = std::fs::remove_file(&path);
}

/// 系统偏移评测：落点在高斯噪声之外整体偏一个固定量（拇指习惯性偏下偏内），比较个性化落点
/// 开 / 关。同一批词先打一遍让模型学，再打一遍统计。
///
/// ```text
/// cargo test -p wind-engine --test it proximity_eval::touch_bias_eval_report -- --ignored --nocapture
/// ```
#[test]
#[ignore]
fn touch_bias_eval_report() {
    let Some(dir) = data_dir() else {
        eprintln!("跳过：build_dev 拼音词库不存在");
        return;
    };
    let n = env_u64("WIND_PROXIMITY_EVAL_N", 600) as usize;
    let seed = env_u64("WIND_PROXIMITY_EVAL_SEED", 20_261_224);
    let mut rng = Rng(seed);
    let mut raw = read_all_dicts(&dir);
    raw.sort_by(|a, b| b.2.cmp(&a.2).then(a.0.cmp(&b.0)));
    let mut seen = HashSet::new();
    let mut pool: Vec<(String, String)> = raw
        .into_iter()
        .filter_map(|(text, code, _)| {
            let input: String = code.split(' ').collect();
            let chars = text.chars().count();
            let ok = (2..=4).contains(&chars)
                && chars == code.split(' ').count()
                && input.bytes().all(|b| b.is_ascii_lowercase())
                && seen.insert(text.clone());
            ok.then_some((text, input))
        })
        .take(6000)
        .collect();
    for i in (1..pool.len()).rev() {
        pool.swap(i, (rng.next() % (i as u64 + 1)) as usize);
    }
    pool.truncate(n);
    let g = KeyGeometry::qwerty_touch();
    let gauss = |rng: &mut Rng| {
        let u = |r: &mut Rng| ((r.next() >> 11) as f64 + 1.0) / (1u64 << 53) as f64;
        let (a, b) = (u(rng), u(rng));
        ((-2.0 * a.ln()).sqrt() * (std::f64::consts::TAU * b).cos()) as f32
    };
    let sigma = 0.20f32;
    for (bx, by) in [(0.0f32, 0.0f32), (0.15, 0.10), (0.25, 0.15)] {
        let mut rng = Rng(seed ^ bx.to_bits() as u64);
        let samples: Vec<TouchSample> = pool
            .iter()
            .map(|(text, input)| {
                let mut wrong = false;
                let taps = input
                    .chars()
                    .map(|c| {
                        let (cx, cy) = center(&g, c);
                        let x = cx + bx + gauss(&mut rng) * sigma;
                        let y = cy + by + gauss(&mut rng) * sigma;
                        let ch = g.keys()[hit_key(&g, x, y)].chars.chars().next().unwrap();
                        wrong |= ch != c;
                        (ch, x, y)
                    })
                    .collect();
                (text.clone(), taps, wrong)
            })
            .collect();
        let miss = samples.iter().filter(|s| s.2).count();
        println!(
            "\n== 系统偏移 ({bx:.2}, {by:.2}) 键 + 标准差 {sigma:.2}：{} 词里 {miss} 个至少按错一键 ==",
            samples.len()
        );
        for (name, adaptive) in [("个性化关", false), ("个性化开", true)] {
            let mut cfg = Config::default();
            cfg.schema.available = vec!["pinyin".to_string()];
            cfg.schema.active = "pinyin".to_string();
            cfg.input.correction.proximity.adaptive = adaptive;
            let mgr = EngineManager::with_store_override_overlay(
                &cfg,
                Some(&dir),
                None,
                None,
                ConfigOverlay::Mobile,
            );
            mgr.set_key_geometry(Some(g.clone()));
            for (_, taps, _) in &samples {
                type_touches(&mgr, taps);
            }
            let (mut all, mut clean, mut noisy) =
                (Tally::default(), Tally::default(), Tally::default());
            for (text, taps, wrong) in &samples {
                let (buf, c) = type_touches(&mgr, taps);
                let p: Vec<&str> = c
                    .iter()
                    .take(PAGE)
                    .filter(|c| c.consumed_length == 0 || c.consumed_length >= buf.len())
                    .map(|c| c.text.as_str())
                    .collect();
                let hit = (
                    c.first().is_some_and(|c| c.text == *text),
                    p.contains(&text.as_str()),
                );
                all.add(hit.0, hit.1);
                if *wrong {
                    noisy.add(hit.0, hit.1);
                } else {
                    clean.add(hit.0, hit.1);
                }
            }
            println!("{name}  全部   {}", all.line());
            println!("{name}  全按对 {}", clean.line());
            println!("{name}  有按错 {}", noisy.line());
        }
    }
}

// ── 码表空码纠错 ─────────────────────────────────────────────────────────────

fn wubi_manager(dir: &std::path::Path, overlay: ConfigOverlay, codetable: bool) -> EngineManager {
    let mut cfg = Config::default();
    cfg.schema.available = vec!["wubi86".to_string()];
    cfg.schema.active = "wubi86".to_string();
    cfg.input.correction.proximity.enabled = true;
    cfg.input.correction.proximity.codetable = codetable;
    EngineManager::with_store_override_overlay(&cfg, Some(dir), None, None, overlay)
}

/// 找一个四码空码及它的来历：`(空码, 换错的位置, 原码, 原码首选)`。把有候选的四码的某一键
/// 换成触屏几何里的右邻键，取第一个换完没有候选的。
fn wubi_empty_code(mgr: &EngineManager) -> (String, usize, String, String) {
    let g = KeyGeometry::qwerty_touch();
    let table = g.neighbors(&ProximityParams::preset(Strength::Standard));
    for code in [
        "wqvb", "trnt", "ggll", "yygy", "ipwu", "khlg", "fhfh", "rqyy",
    ] {
        let Some(top) = mgr.convert(code, 5).candidates.into_iter().next() else {
            continue;
        };
        if top.code != code {
            continue;
        }
        for (at, c) in code.chars().enumerate() {
            for n in table.of(c) {
                let wrong: String = code
                    .chars()
                    .enumerate()
                    .map(|(i, x)| if i == at { n } else { x })
                    .collect();
                if mgr.convert(&wrong, 5).candidates.is_empty() {
                    return (wrong, at, code.to_string(), top.text);
                }
            }
        }
    }
    panic!("没找到可用的空码样本");
}

// 实体键盘（没有触点）：空码时每一位都试邻键，原码的首选作为纠错候选回来，带的是纠正后的码。
// 有候选的码不受影响；单独的开关关掉后空码仍是空码。
#[test]
fn codetable_empty_code_recalls_neighbor_code() {
    let Some(dir) = data_dir() else {
        eprintln!("跳过：build_dev 词库不存在");
        return;
    };
    let off = wubi_manager(&dir, ConfigOverlay::Base, false);
    let (wrong, _, code, want) = wubi_empty_code(&off);
    assert!(off.convert(&wrong, 9).candidates.is_empty());

    let on = wubi_manager(&dir, ConfigOverlay::Base, true);
    let r = on.convert(&wrong, 9);
    let hit = r
        .candidates
        .iter()
        .find(|c| c.text == want)
        .unwrap_or_else(|| panic!("{wrong}（原码 {code}）应纠出「{want}」"));
    assert!(hit.is_corrected && hit.code == code);
    assert!(r.candidates.iter().all(|c| c.is_corrected));
    assert!(!r.is_empty && !r.should_commit);

    let clean = |m: &EngineManager| -> Vec<String> {
        m.convert(&code, 9)
            .candidates
            .into_iter()
            .map(|c| c.text)
            .collect()
    };
    assert_eq!(clean(&on), clean(&off));
}

// 触屏（宿主报了键几何）：只换触点偏向邻键的那一次按键。全按在正中时空码仍是空码。
#[test]
fn codetable_empty_code_follows_touch_evidence() {
    let Some(dir) = data_dir() else {
        eprintln!("跳过：build_dev 词库不存在");
        return;
    };
    let mgr = wubi_manager(&dir, ConfigOverlay::Mobile, true);
    let g = KeyGeometry::qwerty_touch();
    mgr.set_key_geometry(Some(g.clone()));
    // 报了几何之后，不带触点的转换不纠，才找得到空码
    let (wrong, at, code, want) = wubi_empty_code(&mgr);

    let typed = |biased: bool| {
        let mut buf = String::new();
        let mut last = Vec::new();
        for (i, c) in wrong.chars().enumerate() {
            let (cx, cy) = center(&g, c);
            let (x, y) = if biased && i == at {
                // 落点放在按到的键与想按的键的连线上、离按到的键中心 0.45 个键距处
                let (tx, ty) = center(&g, code.chars().nth(at).unwrap());
                (cx + (tx - cx) * 0.45, cy + (ty - cy) * 0.45)
            } else {
                (cx, cy)
            };
            mgr.note_touch(c, x, y);
            buf.push(c);
            last = mgr.convert(&buf, 9).candidates;
        }
        last
    };
    assert!(typed(false).is_empty(), "全按在正中不该纠");
    let c = typed(true);
    assert!(
        c.iter().any(|c| c.text == want && c.is_corrected),
        "{wrong}（原码 {code}）第 {at} 键按偏，应纠出「{want}」，实得 {:?}",
        c.iter().map(|c| &c.text).collect::<Vec<_>>()
    );
}

// ── 双拼 ─────────────────────────────────────────────────────────────────────

fn sp_manager(dir: &std::path::Path, overlay: ConfigOverlay, on: bool) -> EngineManager {
    let mut cfg = Config::default();
    cfg.schema.available = vec!["shuangpin".to_string()];
    cfg.schema.active = "shuangpin".to_string();
    cfg.input.correction.proximity.enabled = on;
    cfg.mobile.correction.proximity = on;
    EngineManager::with_store_override_overlay(&cfg, Some(dir), None, None, overlay)
}

/// 活跃方案的转换结果按界面序排（同 [`ui`]）。
fn ui_active(mgr: &EngineManager, input: &str) -> Vec<wind_candidate::Candidate> {
    let mut c = mgr.convert(input, UI_LIMIT).candidates;
    wind_candidate::drop_corrected_duplicates(&mut c);
    c.sort_by(|a, b| wind_candidate::candidate_display_order(a, b, false, false, input));
    let mut seen = HashSet::new();
    c.retain(|x| seen.insert(x.text.clone()));
    wind_candidate::protect_top_from_corrected(&mut c, input.len());
    c
}

fn texts(c: &[wind_candidate::Candidate]) -> Vec<String> {
    c.iter()
        .take(12)
        .map(|c| format!("{}{}", if c.is_corrected { "*" } else { "" }, c.text))
        .collect()
}

// 触屏双拼（小鹤）：想打 nihc（你好），h 按到 g 键靠 h 的边上成了 nigc——候选里出「你好」，
// 带纠错标记，码是纠正后读音的全拼；原串的「你搞」仍在。全按在正中时与不报触点相同。
#[test]
fn shuangpin_touch_recalls_neighbor_key_word() {
    let Some(dir) = data_dir() else {
        eprintln!("跳过：build_dev 词库不存在");
        return;
    };
    let mgr = sp_manager(&dir, ConfigOverlay::Mobile, true);
    let g = KeyGeometry::qwerty_touch();
    mgr.set_key_geometry(Some(g.clone()));
    let typed = |dx: f32| {
        let mut buf = String::new();
        let mut last = Vec::new();
        for (i, c) in "nigc".chars().enumerate() {
            let (cx, cy) = center(&g, c);
            mgr.note_touch(c, if i == 2 { cx + dx } else { cx }, cy);
            buf.push(c);
            last = mgr.convert(&buf, UI_LIMIT).candidates;
        }
        last
    };
    let plain = typed(0.0);
    assert!(plain.iter().all(|c| !c.is_corrected), "{:?}", texts(&plain));
    let c = typed(0.45);
    let hit = c
        .iter()
        .find(|c| c.text == "你好")
        .unwrap_or_else(|| panic!("应纠出「你好」：{:?}", texts(&c)));
    assert!(hit.is_corrected && hit.code == "nihao", "{hit:?}");
    assert!(c.iter().any(|c| c.text == "你搞" && !c.is_corrected));
}

// 双拼（小鹤）键对按反了先后：想打 womf（我们），wo 按成了 ow——ow 拼不出音节，对调回来是 wo，
// 纠出「我们」，排在换邻键纠出来的词前面。触屏上同样生效；漏键与多键的开关关着时不纠。对调后也拼得出音节的
// 键对（hc ↔ ch）不在此列，原样不动。
#[test]
fn shuangpin_swapped_pair_recalls_word() {
    let Some(dir) = data_dir() else {
        eprintln!("跳过：build_dev 词库不存在");
        return;
    };
    let on = sp_manager(&dir, ConfigOverlay::Base, true);
    let c = ui_active(&on, "owmf");
    let at = c
        .iter()
        .position(|c| c.text == "我们" && c.is_corrected)
        .unwrap_or_else(|| panic!("应纠出「我们」：{:?}", texts(&c)));
    // 对调的代价比换邻键低，排在换邻键纠出来的词前面。
    assert_eq!(at, 0, "{:?}", texts(&c));

    let touch = sp_manager(&dir, ConfigOverlay::Mobile, true);
    touch.set_key_geometry(Some(KeyGeometry::qwerty_touch()));
    assert!(
        ui_active(&touch, "owmf")
            .iter()
            .any(|c| c.text == "我们" && c.is_corrected)
    );

    let mut cfg = Config::default();
    cfg.schema.available = vec!["shuangpin".to_string()];
    cfg.schema.active = "shuangpin".to_string();
    cfg.input.correction.proximity.enabled = true;
    cfg.input.correction.proximity.slips = false;
    let no_slips = EngineManager::with_store_override_overlay(
        &cfg,
        Some(&dir),
        None,
        None,
        ConfigOverlay::Base,
    );
    assert!(
        ui_active(&no_slips, "owmf")
            .iter()
            .all(|c| c.text != "我们")
    );

    let off = sp_manager(&dir, ConfigOverlay::Base, false);
    for clean in ["nich", "womf"] {
        assert_eq!(
            texts(&ui_active(&on, clean)),
            texts(&ui_active(&off, clean)),
            "{clean}"
        );
    }
}

// 实体键盘双拼（小鹤）：nijc 的 jc 拼不出音节（没有 jao），j 的邻键 h 换上去是 hao——
// 纠出「你好」，不占首选。键对都拼得出音节的串不受影响；开关关着时不纠。
#[test]
fn shuangpin_invalid_pair_recalls_neighbor_key() {
    let Some(dir) = data_dir() else {
        eprintln!("跳过：build_dev 词库不存在");
        return;
    };
    let on = sp_manager(&dir, ConfigOverlay::Base, true);
    let off = sp_manager(&dir, ConfigOverlay::Base, false);
    let c = ui_active(&on, "nijc");
    let at = c
        .iter()
        .position(|c| c.text == "你好" && c.is_corrected)
        .unwrap_or_else(|| panic!("应纠出「你好」：{:?}", texts(&c)));
    assert!(at > 0 && at < PAGE, "应在首页且不占首选：{:?}", texts(&c));
    assert!(
        ui_active(&off, "nijc")
            .iter()
            .all(|c| !c.is_corrected && c.text != "你好")
    );
    for clean in ["nihc", "gcxy", "zhdm"] {
        assert_eq!(
            texts(&ui_active(&on, clean)),
            texts(&ui_active(&off, clean)),
            "{clean}"
        );
    }
}
