//! 两字母简拼键（`zd`）的取码窗口：键下码数远多于三字母键，低频词不能被上限整条切掉。
//!
//! 起因：真实词库 `zd` 下有 300+ 个码，「震荡」(w=2110) 按权重排第 69，落在旧的取码上限 64 之外，
//! 召回层就丢了，开大候选窗也捞不回来。自带 wdat 夹具，不依赖 `build_dev/data`。

use wind_dict::cached::CachedDict;
use wind_dict::datformat::WdatWriter;
use wind_engine::Engine;
use wind_engine::pinyin::{Config as PyConfig, PinyinEngine};

/// 目标词在键下的权重位次（0 起）；须大于 64，才能复现被旧上限切掉的形态。
const TARGET_RANK: usize = 80;
const FILLERS: usize = 150;

fn dict(tag: &str) -> CachedDict {
    let dir = std::env::temp_dir().join(format!("wind_abbrev_two_letter_{tag}"));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let wdat = dir.join("t.wdat");
    let mut w = WdatWriter::new();
    let mut abbrev: Vec<(String, i32)> = Vec::new();
    for i in 0..FILLERS {
        // 填充词的全拼码互不相同：`zhai` + 第二音节，保证都是合法两音节、boundary 一致。
        let second = [
            "da", "di", "dian", "dao", "de", "deng", "dong", "du", "duan", "dui",
        ][i % 10];
        let code = format!(
            "{}{}{}",
            ["zi", "zu", "ze", "zuo"][i / 10 % 4],
            second,
            i / 40
        );
        let weight = 100_000 - (i as i32) * 100;
        let (text, weight) = if i == TARGET_RANK {
            ("震荡".to_string(), 2110)
        } else {
            (format!("填{i:03}"), weight)
        };
        let code = if i == TARGET_RANK {
            "zhendang".to_string()
        } else {
            code
        };
        // 第一音节长度决定 boundary 的第二个起点位。
        let first_len = if i == TARGET_RANK {
            4
        } else {
            code.len() - second.len() - (i / 40 > 0) as usize
        };
        let boundary = 1u64 | (1u64 << first_len);
        w.add_with_boundary(code.clone(), vec![(text, weight, 0, boundary)]);
        abbrev.push((code, weight));
    }
    abbrev.sort_by_key(|a| std::cmp::Reverse(a.1));
    w.add_abbrev("zd".into(), abbrev);
    w.write(&wdat).unwrap();
    CachedDict::load_at(&dir.join("t.dict.yaml"), &wdat).expect("加载 wdat 夹具")
}

#[test]
fn low_frequency_word_under_two_letter_abbrev_is_recalled() {
    let e = PinyinEngine::new(PyConfig::default(), dict("recall"));
    let t: Vec<String> = e
        .convert("zd", 300)
        .map(|r| r.candidates.into_iter().map(|c| c.text).collect())
        .unwrap_or_default();
    assert!(
        t.contains(&"震荡".to_string()),
        "两字母简拼应把键下全部码都召回（第 {TARGET_RANK} 位也不能丢）: 共 {} 条",
        t.len()
    );
}
