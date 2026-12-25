//! 句中纠错音节参与整句：`buchogntu`（`chogn` 是 `chong` 的换位错拼）出「不冲突」，且不改打对了的
//! 输入的首选。
//!
//! 位次按界面序（`candidate_display_order`）取。真实词库在 `build_dev/data`，缺失时跳过。

use std::path::{Path, PathBuf};

use wind_candidate::Candidate;
use wind_config::Config;
use wind_engine::EngineManager;

fn data_dir() -> Option<PathBuf> {
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../build_dev/data");
    p.join("schemas/pinyin/cn_dicts/base.dict.yaml")
        .exists()
        .then_some(p)
}

/// `all_rules`：八条内置规则全开（撞车最多的一档）；否则只加开 `gn_ng`（默认关）。
fn manager(dir: &Path, correction: bool, all_rules: bool) -> EngineManager {
    let mut cfg = Config::default();
    cfg.schema.available = vec!["pinyin".to_string()];
    cfg.schema.active = "pinyin".to_string();
    let c = &mut cfg.input.correction;
    c.enabled = correction;
    c.rules.gn_ng = true;
    if all_rules {
        let r = &mut c.rules;
        r.on_ong = true;
        r.vowel_swap = true;
        r.legacy_spelling = true;
        r.h_misplaced = true;
        r.mg_ng = true;
        r.n_before_g = true;
        r.ai_ia = true;
    }
    EngineManager::new(&cfg, Some(dir))
}

fn ui(mgr: &EngineManager, input: &str) -> Vec<Candidate> {
    let mut c = mgr.convert_with("pinyin", input, 300).candidates;
    c.sort_by(|a, b| wind_candidate::candidate_display_order(a, b, false, false, input));
    c
}

fn texts(c: &[Candidate]) -> Vec<&str> {
    c.iter().take(7).map(|c| c.text.as_str()).collect()
}

/// 纠错音节前后都有完整音节时，纠错读法要能与前后的词组句并居首（整串没有非纠错的完整解释）。
#[test]
fn mid_sentence_correction_tops() {
    let Some(dir) = data_dir() else {
        eprintln!("跳过：无 build_dev/data 词库");
        return;
    };
    let mgr = manager(&dir, true, false);
    for (input, want) in [
        ("buchogntu", "不冲突"),
        ("buyognqule", "不用去了"),
        ("womenbuyognqu", "我们不用去"),
    ] {
        let c = ui(&mgr, input);
        let top = &c[0];
        assert_eq!(top.text, want, "{input}: {:?}", texts(&c));
        assert!(top.is_corrected, "{input}: 纠错整句须标纠错");
    }
}

/// 简拼读法把纠错音节从中间拆开（`yogn` 读成 哟 + 给你）时，纠错整句居首；拆开的那句仍在候选里。
#[test]
fn abbrev_split_of_misspelling_yields_to_correction() {
    let Some(dir) = data_dir() else {
        eprintln!("跳过：无 build_dev/data 词库");
        return;
    };
    let on = manager(&dir, true, false);
    let off = manager(&dir, false, false);
    for (input, want) in [
        ("zenmebunegnyong", "怎么不能用"),
        ("yijignwanchegnle", "已经完成了"),
        ("hainegndaikuanma", "还能贷款吗"),
    ] {
        let c = ui(&on, input);
        assert_eq!(c[0].text, want, "{input}: {:?}", texts(&c));
        let split = &ui(&off, input)[0].text;
        assert!(
            c.iter().any(|x| x.text == *split),
            "{input}: 「{split}」不见了"
        );
    }
}

/// 打对的输入（含撞上纠错拼写的混合简拼）首选与关纠错时相同：纠错整句让位于吃满整串的
/// 非纠错词条。前三条是常用全拼整句，其后是纠错整句曾抢走首选的混合简拼（规则全开）。
#[test]
fn typed_input_top_unchanged() {
    let Some(dir) = data_dir() else {
        eprintln!("跳过：无 build_dev/data 词库");
        return;
    };
    let on = manager(&dir, true, true);
    let off = manager(&dir, false, true);
    let mut changed = Vec::new();
    for input in [
        "buchongtu",
        "womenbuyongqu",
        "jintianqutushuguan",
        "nagni",
        "yignanhai",
        "yignaode",
        "bagnei",
        "naxnian",
        "yigexnian",
        "qniyiding",
        "buranghzi",
    ] {
        let a = ui(&on, input);
        let b = ui(&off, input);
        if a.first().map(|c| &c.text) != b.first().map(|c| &c.text) {
            changed.push(format!("{input}: {:?} -> {:?}", texts(&b), texts(&a)));
        }
    }
    assert!(changed.is_empty(), "{changed:#?}");
}

/// 手动分隔符下纠错整句照样居首；分隔符只约束纠错在哪一段里发生，不关掉纠错。
#[test]
fn separator_correction_tops() {
    let Some(dir) = data_dir() else {
        eprintln!("跳过：无 build_dev/data 词库");
        return;
    };
    let mgr = manager(&dir, true, false);
    for (input, want) in [
        ("bu'chogn'tu", "不冲突"),
        ("bu'chogntu", "不冲突"),
        ("buchogn'tu", "不冲突"),
        ("wo'men'bu'yogn'qu", "我们不用去"),
    ] {
        let c = ui(&mgr, input);
        let top = &c[0];
        assert_eq!(top.text, want, "{input}: {:?}", texts(&c));
        assert!(top.is_corrected, "{input}: 纠错整句须标纠错");
        assert_eq!(top.consumed_length, input.len(), "{input}");
    }
}

/// 带分隔符、打对了的输入首选与关纠错时相同（规则全开）；跨分隔符才凑得成纠错拼写的
/// （`go'gnping`、`x'ai`）不纠。
#[test]
fn separator_typed_input_top_unchanged() {
    let Some(dir) = data_dir() else {
        eprintln!("跳过：无 build_dev/data 词库");
        return;
    };
    let on = manager(&dir, true, true);
    let off = manager(&dir, false, true);
    let mut changed = Vec::new();
    for input in [
        "bu'chong'tu",
        "bu'chongtu",
        "xi'an",
        "ji'nan",
        "fang'an",
        "xi'ai",
        "na'gni",
        "n'hao",
        "gong'ping",
        "jin'tian'qu'tu'shu'guan",
        "na'ge'nian'dai",
        "go'gnping",
        "x'ai",
    ] {
        let a = ui(&on, input);
        let b = ui(&off, input);
        if a.first().map(|c| &c.text) != b.first().map(|c| &c.text)
            || a.iter().take(7).any(|c| c.is_corrected)
        {
            changed.push(format!("{input}: {:?} -> {:?}", texts(&b), texts(&a)));
        }
    }
    assert!(changed.is_empty(), "{changed:#?}");
}
