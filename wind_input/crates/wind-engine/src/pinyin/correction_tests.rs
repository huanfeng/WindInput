use super::*;
use crate::pinyin::fuzzy::VALID_SYLLABLES;
use wind_config::{CorrectionConfig, CorrectionRuleToggles};

fn rules(f: impl FnOnce(&mut CorrectionConfig)) -> CorrectionRules {
    let mut c = CorrectionConfig::default();
    f(&mut c);
    CorrectionRules::from_config(&c)
}

#[test]
fn gn_ng_fixes_ogn() {
    assert_eq!(
        rules(|c| c.rules.gn_ng = true).corrections_of("gogn"),
        ["gong"]
    );
}
#[test]
fn gn_ng_fixes_ign() {
    assert_eq!(
        rules(|c| c.rules.gn_ng = true).corrections_of("dign"),
        ["ding"]
    );
}
#[test]
fn on_ong_fixes_on() {
    assert_eq!(rules(|_| {}).corrections_of("gon"), ["gong"]);
}
#[test]
fn vowel_swap_fixes_ia_after_h() {
    assert_eq!(rules(|_| {}).corrections_of("hia"), ["hai"]);
}
#[test]
fn legacy_off_by_default() {
    assert!(rules(|_| {}).corrections_of("liou").is_empty());
}
#[test]
fn legacy_on_fixes_liou() {
    assert_eq!(
        rules(|c| c.rules.legacy_spelling = true).corrections_of("liou"),
        ["liu"]
    );
}
#[test]
fn disabled_yields_nothing() {
    assert!(rules(|c| c.enabled = false).is_empty());
}
#[test]
fn never_registers_legal_syllable() {
    let r = rules(|c| {
        c.rules = CorrectionRuleToggles {
            gn_ng: true,
            on_ong: true,
            vowel_swap: true,
            legacy_spelling: true,
            h_misplaced: true,
            mg_ng: true,
            n_before_g: true,
            ai_ia: true,
        }
    });
    for s in r.spellings() {
        assert!(!VALID_SYLLABLES.contains(s), "{s}");
        assert!(!s.starts_with(['a', 'e', 'o']));
    }
}
#[test]
fn custom_rule_applies_alone() {
    let r = rules(|c| {
        c.rules.gn_ng = false;
        c.custom = vec!["ogn=ong".into()];
    });
    assert_eq!(r.corrections_of("gogn"), ["gong"]);
    assert!(r.corrections_of("dign").is_empty());
}
/// 声母限定照 §5.2 表：`ai←ia` 只对 w/g/h/k，`ei←ie` 只对 j/q/x，`ie←ei` 只对 w/f/g/h/k/z。
#[test]
fn vowel_swap_respects_initial_restrictions() {
    let r = rules(|_| {});
    assert_eq!(r.corrections_of("kia"), ["kai"]);
    assert!(
        r.corrections_of("bia").is_empty(),
        "b 不在 ai←ia 的声母表里"
    );
    assert_eq!(r.corrections_of("jei"), ["jie"]);
    assert_eq!(r.corrections_of("zie"), ["zei"]);
    assert!(r.corrections_of("bie").is_empty(), "bie 合法");
    assert_eq!(r.corrections_of("yuo"), ["you"]);
    assert!(r.corrections_of("duo").is_empty(), "duo 合法");
    assert_eq!(r.corrections_of("boa"), ["bao"]);
    assert_eq!(r.corrections_of("xioa"), ["xiao"]);
    assert_eq!(r.corrections_of("xoia"), ["xiao"]);
    assert_eq!(r.corrections_of("guia"), Vec::<String>::new());
    assert_eq!(r.corrections_of("gaui"), ["guai"]);
    assert_eq!(r.corrections_of("giu"), ["gui"]);
    assert_eq!(r.corrections_of("jui"), ["jiu"]);
    assert_eq!(r.wrong_spellings_of("xiao"), ["xioa", "xoia"]);
}

/// 默认关的规则各自开了才生效。
#[test]
fn off_by_default_rules_need_their_toggle() {
    let base = rules(|_| {});
    for (typed, correct, on) in [
        (
            "hzong",
            "zhong",
            (|c: &mut CorrectionConfig| c.rules.h_misplaced = true) as fn(&mut CorrectionConfig),
        ),
        ("zih", "zhi", |c| c.rules.h_misplaced = true),
        ("bimg", "bing", |c| c.rules.mg_ng = true),
        ("bnag", "bang", |c| c.rules.n_before_g = true),
        ("xai", "xia", |c| c.rules.ai_ia = true),
        ("dnu", "dun", |c| c.rules.ai_ia = true),
        ("duei", "dui", |c| c.rules.legacy_spelling = true),
    ] {
        assert!(base.corrections_of(typed).is_empty(), "{typed}");
        assert_eq!(rules(on).corrections_of(typed), [correct], "{typed}");
    }
}

/// 生成不出可用错误拼写的自定义规则整条跳过，不影响其余规则。
#[test]
fn custom_rule_without_output_is_skipped() {
    let r = rules(|c| {
        c.custom = vec!["xyz=qqq".into(), "dui=diu".into(), "bad".into()];
    });
    assert_eq!(r.spellings().count(), rules(|_| {}).spellings().count());
}

/// 冲突 = 错误写法能切成合法音节或简拼（设计 §2.1）。
#[test]
fn conflict_example_splits_wrong_spelling() {
    assert_eq!(conflict_example("tuen").as_deref(), Some("tuen = tu+en"));
    assert_eq!(conflict_example("xign").as_deref(), Some("xign = xi+g+n"));
    assert_eq!(conflict_example("nage").as_deref(), Some("nage = na+ge"));
    assert_eq!(conflict_example("hzong").as_deref(), Some("hzong = h+zong"));
    assert_eq!(conflict_example("xai").as_deref(), Some("xai = x+ai"));
}

#[test]
fn conflict_example_none_when_unsplittable() {
    assert_eq!(conflict_example("gogn"), None);
    assert_eq!(conflict_example("hia"), None);
    assert_eq!(conflict_example("boa"), None, "单个元音不算一段");
    assert_eq!(conflict_example("tu"), None, "整串就是一个音节，不是冲突");
    assert_eq!(conflict_example(""), None);
}

/// 自定义规则：取它生成的错误拼写里第一个有冲突的；无效规则给原因。
#[test]
fn custom_rule_conflict_reports_first_example() {
    let ex = custom_rule_conflict("uen=un").unwrap().unwrap();
    assert!(ex.ends_with("u+en"), "{ex}");
    assert_eq!(
        custom_rule_conflict("ogn=ong").unwrap().as_deref(),
        Some("logn = lo+g+n")
    );
    assert_eq!(custom_rule_conflict("ioa=iao"), Ok(None));
    assert!(custom_rule_conflict("bad").is_err());
    assert!(custom_rule_conflict("dui=diu").is_err(), "生成不出可用拼写");
}

#[test]
fn custom_rule_invalid_is_rejected() {
    assert!(parse_custom("ogn").is_err());
    assert!(parse_custom("=ong").is_err());
}

use crate::proximity::{KeyGeometry, ProximityParams, Strength};

fn proximity(geometry: &KeyGeometry, strength: Strength) -> CorrectionRules {
    let params = ProximityParams::preset(strength);
    let mut r = CorrectionRules::default();
    r.add_proximity(&geometry.neighbors(&params), &params);
    r
}

const STRENGTHS: [Strength; 3] = [
    Strength::Conservative,
    Strength::Standard,
    Strength::Aggressive,
];

// 邻键错拼纠回原音节：a 按成 s、n 按成 m。
#[test]
fn proximity_corrects_adjacent_key() {
    let r = proximity(&KeyGeometry::qwerty_touch(), Strength::Standard);
    assert!(r.corrections_of("hso").iter().any(|s| s == "hao"));
    assert!(r.corrections_of("komg").iter().any(|s| s == "kong"));
    // 隔一个键的不是邻键。
    assert!(r.corrections_of("hdo").is_empty());
    // 一个错拼可以对应几个音节：g 的邻键有 t、y，i 的邻键有 o。
    assert_eq!(r.corrections_of("ging"), ["gong", "ting", "ying"]);
}

// 换成辅音后整串都是声母的（`zhpng`）当作简拼，各档都不收；
// 能读成「声母 + 音节」的（`sga` = s + ga）只有积极档收。
#[test]
fn proximity_rejects_abbreviation_lookalikes() {
    let g = KeyGeometry::qwerty_touch();
    for st in STRENGTHS {
        assert!(proximity(&g, st).corrections_of("zhpng").is_empty());
    }
    assert!(
        proximity(&g, Strength::Standard)
            .corrections_of("sga")
            .is_empty()
    );
    assert!(
        proximity(&g, Strength::Aggressive)
            .corrections_of("sga")
            .iter()
            .any(|s| s == "sha")
    );
}

// 四条约束逐条钉住：收了任何一类，打对的输入就会多出纠错候选。
#[test]
fn proximity_spellings_never_collide_with_valid_input() {
    for g in [KeyGeometry::qwerty_touch(), KeyGeometry::qwerty_physical()] {
        for st in STRENGTHS {
            let r = proximity(&g, st);
            let filter = ProximityParams::preset(st).conflict;
            for w in r.spellings() {
                assert!(!VALID_SYLLABLES.contains(w), "{w} 是合法音节");
                assert!(!w.starts_with(['a', 'e', 'i', 'o', 'u', 'v']), "{w}");
                assert!(!is_syllable_prefix(w), "{w} 是合法音节的开头");
                assert!(!conflicts(w, ConflictFilter::PureInitials), "{w} 是简拼");
                assert!(!conflicts(w, filter), "{w} 可切开");
            }
        }
    }
}

// 冲突判据本身：音节加声母、纯声母串、切不开的串。
#[test]
fn proximity_conflict_filter() {
    assert!(conflicts("sga", ConflictFilter::AnySplit));
    assert!(!conflicts("sga", ConflictFilter::PureInitials));
    assert!(conflicts("zhpng", ConflictFilter::AnySplit));
    assert!(conflicts("zhpng", ConflictFilter::PureInitials));
    assert!(!conflicts("hso", ConflictFilter::AnySplit));
    assert!(is_syllable_prefix("qio") && !is_syllable_prefix("hso"));
}

// 音节长度下限：保守档不碰三个字母的音节，标准档不碰两个字母的。
#[test]
fn proximity_respects_min_syllable_len() {
    let g = KeyGeometry::qwerty_touch();
    for st in STRENGTHS {
        let min = ProximityParams::preset(st).min_syllable_len;
        let r = proximity(&g, st);
        assert!(r.spellings().all(|w| w.len() >= min));
    }
    // `gso`（gao）三个字母：标准档收，保守档不收。
    assert!(
        proximity(&g, Strength::Conservative)
            .corrections_of("gso")
            .is_empty()
    );
    assert_eq!(
        proximity(&g, Strength::Standard).corrections_of("gso"),
        ["gao"]
    );
}

// 档位越高可纠的拼写越多，且包含低一档的全部。数量级钉个范围：突增说明过滤失效。
#[test]
fn proximity_strength_widens_spelling_set() {
    let g = KeyGeometry::qwerty_touch();
    let sets: Vec<Vec<String>> = STRENGTHS
        .iter()
        .map(|&st| proximity(&g, st).spellings().map(str::to_string).collect())
        .collect();
    for w in sets.windows(2) {
        assert!(w[0].len() < w[1].len());
        assert!(w[0].iter().all(|s| w[1].contains(s)));
    }
    let n: Vec<usize> = sets.iter().map(Vec::len).collect();
    assert!((100..400).contains(&n[0]), "{n:?}");
    assert!((500..1200).contains(&n[1]), "{n:?}");
    assert!(n[2] < 6000, "{n:?}");
}

// 自定义布局：邻键错拼跟着几何走，同一个错拼在两种布局下结论相反。
#[test]
fn proximity_follows_custom_geometry() {
    let g = KeyGeometry::from_rows(&[(0.0, "pyfgcrl"), (0.0, "aoeuidhtns"), (0.0, "qjkxbmwvz")]);
    let r = proximity(&g, Strength::Standard);
    // 中排 t 与 n 相邻，m 在下排、离 n 三个键。
    assert!(r.corrections_of("chotg").iter().any(|s| s == "chong"));
    assert!(r.corrections_of("chomg").is_empty());
    let qwerty = proximity(&KeyGeometry::qwerty_touch(), Strength::Standard);
    assert!(qwerty.corrections_of("chomg").iter().any(|s| s == "chong"));
    assert!(qwerty.corrections_of("chotg").is_empty());
}

// 与换位规则并存：两边的拼写都在，已有的不被邻键覆盖。
#[test]
fn proximity_merges_with_transposition_rules() {
    let mut r = CorrectionRules::from_config(&wind_config::CorrectionConfig::default());
    let before: Vec<String> = r.spellings().map(str::to_string).collect();
    let params = ProximityParams::preset(Strength::Standard);
    let added = r.add_proximity(&KeyGeometry::qwerty_touch().neighbors(&params), &params);
    assert!(added > 0);
    assert_eq!(r.spellings().count(), before.len() + added);
    assert!(before.iter().all(|w| !r.corrections_of(w).is_empty()));
}

// 漏键 / 多键的错拼：收非法的（`zhog`、`guuo`），不收能读成合法输入的（`haao` = ha + ao）、合法输入打到一半的样子
// （`zhbe` = zh + ben 的开头，`je` = j + e），也不收音节的开头（`zhon` 是 zhong 漏了末尾）。
#[test]
fn slips_accept_only_spellings_no_legal_input_passes_through() {
    let g = crate::proximity::KeyGeometry::qwerty_touch();
    let p = crate::proximity::ProximityParams::preset(crate::proximity::Strength::Standard);
    let mut r = CorrectionRules::default();
    let added = r.add_slips(&g.neighbors(&p), &p);
    assert!(added > 0);
    assert!(r.corrections_of("zhog").contains(&"zhong".to_string()));
    assert!(r.corrections_of("guuo").contains(&"guo".to_string()));
    for legal in ["haao", "zhbe", "je", "jnia", "zhon", "hao", "zhben"] {
        assert!(r.corrections_of(legal).is_empty(), "{legal}");
    }
    // 每条错拼都不是合法音节、不以元音开头
    for w in r.spellings() {
        assert!(!w.starts_with(['a', 'e', 'i', 'o', 'u', 'v']), "{w}");
    }
}
