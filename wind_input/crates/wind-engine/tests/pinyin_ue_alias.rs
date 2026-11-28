//! n/l 后的 `ue` 既是 üe（`lve`）又是 `lu|e`：真实词库下两种读法都要出得来，且 üe 的首选不变。
//!
//! 依赖 `build_dev/data` 真实词库（缺失则跳过）：夹具里没有真实竞争者（同音词、别的切法）时，
//! 这类「谁排前面」的断言测的是一个不存在的世界。

use std::path::PathBuf;

use wind_config::Config;
use wind_engine::EngineManager;

fn manager() -> Option<EngineManager> {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("..")
        .join("build_dev")
        .join("data");
    if !dir.join("schemas/pinyin/cn_dicts/base.dict.yaml").exists() {
        eprintln!("跳过：build_dev 拼音词库不存在");
        return None;
    }
    let mut cfg = Config::default();
    cfg.schema.available = vec!["pinyin".to_string()];
    cfg.schema.active = "pinyin".to_string();
    Some(EngineManager::new(&cfg, Some(&dir)))
}

/// 界面序：与协调器同一个比较器、同文去重。
fn ui(mgr: &EngineManager, input: &str) -> (Vec<String>, String) {
    let r = mgr.convert_with("pinyin", input, 300);
    let mut c = r.candidates;
    c.sort_by(|a, b| wind_candidate::candidate_display_order(a, b, false, false, input));
    let mut seen = std::collections::HashSet::new();
    c.retain(|x| seen.insert(x.text.clone()));
    (c.into_iter().map(|x| x.text).collect(), r.preedit_display)
}

fn first_n(t: &[String], n: usize) -> &[String] {
    &t[..t.len().min(n)]
}

/// üe 读法的首选不变：`lue` 仍是「略」、`nue` 仍是「虐」，编码栏仍显示归一后的 `lve`/`nve`；
/// 同一串击键的 `lu|e` 读法作为备选露出来。
#[test]
fn ue_keeps_umlaut_first_and_exposes_lu_e_alternative() {
    let Some(mgr) = manager() else { return };
    for (input, first, alt, preedit) in [("lue", "略", "路额", "lve"), ("nue", "虐", "怒额", "nve")]
    {
        let (t, p) = ui(&mgr, input);
        assert_eq!(t[0], first, "{input}: {:?}", first_n(&t, 8));
        assert!(
            t.contains(&alt.to_string()),
            "{input} 应露出「{alt}」: {:?}",
            first_n(&t, 20)
        );
        assert_eq!(p, preedit, "{input} 编码栏");
    }
}

/// `ue` 后接 r/n 时也要有 `lu|er`、`nu|er` 的读法：鲁尔、努尔哈赤不能被 `lv'er` 吃掉。
#[test]
fn ue_before_er_reaches_lu_er_words() {
    let Some(mgr) = manager() else { return };
    let (t, p) = ui(&mgr, "luer");
    assert_eq!(t[0], "鲁尔", "{:?}", first_n(&t, 8));
    assert!(
        t.contains(&"驴儿".to_string()),
        "üe 读法仍要在: {:?}",
        first_n(&t, 12)
    );
    assert_eq!(p, "lu'er", "首选是 lu|er 读法，编码栏跟着它");

    let (t, _) = ui(&mgr, "nuer");
    assert!(t.contains(&"努尔".to_string()), "{:?}", first_n(&t, 12));
    assert!(t.contains(&"女儿".to_string()), "{:?}", first_n(&t, 12));

    let (t, p) = ui(&mgr, "nuerhachi");
    assert_eq!(t[0], "努尔哈赤", "{:?}", first_n(&t, 8));
    assert_eq!(p, "nu'er'ha'chi");

    let (t, p) = ui(&mgr, "ailuen");
    assert_eq!(t[0], "艾露恩", "{:?}", first_n(&t, 8));
    assert_eq!(p, "ai'lu'en");
}

/// 整句里两种读法都在图上：既有 üe 的词照常打得出，`lu|e` 的读法也能组句。
#[test]
fn sentences_keep_both_readings() {
    let Some(mgr) = manager() else { return };
    let (t, p) = ui(&mgr, "zhanluerenwu");
    assert_eq!(t[0], "战略任务", "{:?}", first_n(&t, 8));
    assert_eq!(p, "zhan'lve'ren'wu");

    let (t, p) = ui(&mgr, "nuenv");
    assert_eq!(t[0], "虐女", "{:?}", first_n(&t, 8));
    assert_eq!(p, "nve'nv");

    let (t, _) = ui(&mgr, "puluezi");
    for want in ["谱略字", "铺路蛾子"] {
        assert!(
            t.contains(&want.to_string()),
            "puluezi 应有「{want}」: {:?}",
            first_n(&t, 12)
        );
    }
}

/// 用户明确打了 `v` 或 `'` 就是明确的读法，不能多出另一种：`nver` 不出「努尔」。
#[test]
fn explicit_v_and_separator_are_not_ambiguous() {
    let Some(mgr) = manager() else { return };
    let (t, p) = ui(&mgr, "nver");
    assert_eq!(t[0], "女儿", "{:?}", first_n(&t, 8));
    assert!(!t.contains(&"努尔".to_string()), "{:?}", first_n(&t, 20));
    assert_eq!(p, "nv'er");

    let (t, _) = ui(&mgr, "lver");
    assert_eq!(t[0], "驴儿", "{:?}", first_n(&t, 8));
    assert!(!t.contains(&"鲁尔".to_string()), "{:?}", first_n(&t, 20));

    let (t, p) = ui(&mgr, "lu'e");
    assert_eq!(t[0], "路额");
    assert_eq!(p, "lu'e");
}
