use super::*;

use super::testing::tiny_model;

const VOCAB: &[&str] = &[
    "<pad>", "<bos>", "<eos>", "<brk>", "<unk>", "我们", "今天", "，", "的", "我", "们", "天气",
    "😂",
];
const SEG: &[(&str, u32)] = &[
    ("我们", 100),
    ("我", 50),
    ("们", 5),
    ("今天", 80),
    ("天气", 60),
    ("今", 10),
    ("天", 20),
    ("气", 8),
    ("研究生", 30),
    ("研究", 40),
    ("生命", 40),
];

fn model() -> NnModel {
    NnModel::parse(&tiny_model(VOCAB, SEG, false)).unwrap()
}

fn toks(m: &NnModel, s: &str) -> Vec<&'static str> {
    m.tokenize(s)
        .into_iter()
        .map(|i| VOCAB[i as usize])
        .collect()
}

#[test]
fn rejects_bad_files() {
    assert!(NnModel::parse(b"XXXX").is_err());
    let good = tiny_model(VOCAB, SEG, false);
    assert!(
        NnModel::parse(&good[..good.len() - 3]).is_err(),
        "截断的文件"
    );
    let mut v1 = good.clone();
    v1[4] = 1;
    assert!(NnModel::parse(&v1).is_err(), "旧版本（不带词表）");
}

#[test]
fn tokenize_follows_max_probability_route() {
    let m = model();
    assert_eq!(toks(&m, "我们今天天气"), ["我们", "今天", "天气"]);
    // 「研究生命」：研究|生命（40·40）胜过 研究生|命（30·单字 1）
    assert_eq!(m.tokenize("研究生命").len(), 2);
    // 词表外的词照切，记号是未登录
    assert_eq!(m.tokenize("研究生"), [UNK]);
}

#[test]
fn tokenize_punct_breaks_and_emoji() {
    let m = model();
    // 半角逗号转全角后是记号；字母数字空格是断点，连着的只记一个
    assert_eq!(toks(&m, "我们,今天"), ["我们", "，", "今天"]);
    assert_eq!(toks(&m, "我们 OK 12 今天"), ["我们", "<brk>", "今天"]);
    assert_eq!(toks(&m, "今天😂"), ["今天", "😂"]);
    // 词表外的 emoji 是未登录，不是断点
    assert_eq!(toks(&m, "今天🎉"), ["今天", "<unk>"]);
}

#[test]
fn predict_is_sorted_and_cache_matches_fresh_run() {
    for q8 in [false, true] {
        let bytes = tiny_model(VOCAB, SEG, q8);
        let m = NnModel::parse(&bytes).unwrap();
        // 先推进短前文，再追加：应复用缓存，结果与全新模型从头算一致
        let _ = m.predict("我们", 5);
        let warm = m.predict("我们今天", 5);
        let cold = NnModel::parse(&bytes).unwrap().predict("我们今天", 5);
        assert_eq!(warm.len(), 5);
        for (a, b) in warm.iter().zip(&cold) {
            assert_eq!(a.0, b.0);
            assert!((a.1 - b.1).abs() < 1e-5);
        }
        assert!(warm.windows(2).all(|p| p[0].1 >= p[1].1), "概率降序");
        assert!(
            warm.iter()
                .all(|(i, p)| *i >= SPECIAL && *p > 0.0 && *p <= 1.0)
        );
        // 换了前文（不是追加）：缓存作废重算，仍与全新模型一致
        let other = m.predict("天气", 5);
        let fresh = NnModel::parse(&bytes).unwrap().predict("天气", 5);
        assert_eq!(
            other.iter().map(|x| x.0).collect::<Vec<_>>(),
            fresh.iter().map(|x| x.0).collect::<Vec<_>>()
        );
    }
}

#[test]
fn predict_truncates_long_context_like_training() {
    let m = model();
    // 超过最大长度 - 1 的前文只留末尾若干个记号（段首记号一并截掉），不崩
    let long = "我们今天，".repeat(10);
    assert_eq!(m.predict(&long, 3).len(), 3);
}

fn hit(t: &str, src: AssocSource) -> AssocHit {
    AssocHit {
        text: t.to_string(),
        commit: None,
        source: src,
        score: 0,
    }
}

fn texts(v: &[AssocHit]) -> Vec<&str> {
    v.iter().map(|h| h.text.as_str()).collect()
}

/// 个人历史不再钉在最前：与模型分同一量纲比，模型很看好的词排在它前面，模型拿不准的词排在它后面。
#[test]
fn rerank_scores_history_alongside_the_model() {
    let hits = vec![
        hit("常去", AssocSource::History),
        hit("的", AssocSource::Bigram),
        hit("是", AssocSource::Bigram),
        hit("在", AssocSource::Bigram),
    ];
    // 模型很看好「在家」「在」开头的词，以及原列表没有的「去」
    let top = [("在家", 0.4), ("去", 0.3), ("的", 0.05)];
    let out = rerank(hits, &top, 9, true, |_| true);
    assert_eq!(texts(&out), ["在", "在家", "去", "常去", "的", "是"]);
}

#[test]
fn rerank_respects_allow_and_empty_input() {
    let hits = vec![hit("的", AssocSource::Bigram)];
    let top = [("，", 0.5), ("吃饭", 0.3), ("hello", 0.1)];
    let out = rerank(hits.clone(), &top, 9, true, |t| t != "，");
    assert_eq!(texts(&out), ["吃饭", "的"], "标点被拒、非汉字不补");
    assert!(
        rerank(Vec::new(), &top, 9, true, |_| true).is_empty(),
        "原本不出就不出"
    );
    assert_eq!(
        texts(&rerank(hits.clone(), &top, 1, true, |_| true)),
        ["，"],
        "截到上限"
    );
    // 空格选首个联想时，标点不占头名
    assert_eq!(
        texts(&rerank(hits, &top, 9, false, |_| true)),
        ["吃饭", "，", "的"]
    );
}

/// 边界回退：末记号「我」退回去，更长的记号「我们」去掉「我」后的「们」也是接下来的文本。
#[test]
fn next_texts_backs_off_over_the_last_token() {
    let m = model();
    let next = m.next_texts("今天我", 20);
    let men = next.iter().find(|(t, _)| t == "们").map(|x| x.1);
    assert!(men.is_some_and(|p| p > 0.0), "{next:?}");
    let total: f32 = next.iter().map(|x| x.1).sum();
    assert!(total <= 1.0 + 1e-4, "概率和 {total}");
    assert!(next.windows(2).all(|p| p[0].1 >= p[1].1), "降序");
    // 末记号是标点：不回退，与 predict 同一份记号
    let plain: Vec<String> = m
        .predict("我们，", 20)
        .into_iter()
        .map(|(i, _)| m.token(i).to_string())
        .collect();
    let got: Vec<String> = m
        .next_texts("我们，", 20)
        .into_iter()
        .map(|x| x.0)
        .collect();
    assert_eq!(got, plain);
}

#[test]
fn next_texts_backs_off_over_an_unknown_last_word() {
    let m = model();
    // 「天」在切词词典里、不在词表里（训练时记作 UNK）；词表里以它开头的只有「天气」
    assert_eq!(toks(&m, "我天"), ["我", "<unk>"]);
    let next = m.next_texts("我天", 20);
    let qi = next.iter().find(|(t, _)| t == "气").map(|x| x.1);
    assert!(qi.is_some_and(|p| p > 0.0), "{next:?}");
    let total: f32 = next.iter().map(|x| x.1).sum();
    assert!(total <= 1.0 + 1e-4, "概率和 {total}");
    // 词表里没有以它开头的记号：不回退，与 predict 同一份记号
    let plain: Vec<String> = m
        .predict("我研究", 20)
        .into_iter()
        .map(|(i, _)| m.token(i).to_string())
        .collect();
    let got: Vec<String> = m
        .next_texts("我研究", 20)
        .into_iter()
        .map(|x| x.0)
        .collect();
    assert_eq!(got, plain);
    // UNK 后面又有别的记号：照常
    assert!(!m.next_texts("我天😂", 20).is_empty());
}

/// 对着 PyTorch 导出的参考答案核对切词与推理：
/// `WIND_ASSOC_NN_REF=assoc_nn.bin,ref.json cargo test -p wind-assoc nn::tests::matches_pytorch -- --ignored --nocapture`
#[test]
#[ignore = "需要导出的模型与参考答案，手动跑"]
fn matches_pytorch_reference() {
    let Ok(spec) = std::env::var("WIND_ASSOC_NN_REF") else {
        eprintln!("跳过：未设 WIND_ASSOC_NN_REF");
        return;
    };
    let (bin, json) = spec.split_once(',').expect("模型,参考");
    let m = NnModel::parse(&std::fs::read(bin).unwrap()).unwrap();
    let text = std::fs::read_to_string(json).unwrap();
    // 极简 json 读取：每条 {"text": "...", "seq": [...], "top": [...], "lp": [...]}
    let field = |s: &str, key: &str| -> String {
        let i = s.find(key).unwrap() + key.len();
        let j = s[i..].find(']').unwrap() + i;
        s[s[i..].find('[').unwrap() + i + 1..j].to_string()
    };
    let nums = |s: String| -> Vec<f64> {
        s.split(',')
            .filter(|x| !x.trim().is_empty())
            .map(|x| x.trim().parse().unwrap())
            .collect()
    };
    let (mut n, mut seq_ok, mut top1, mut top5, mut maxerr) = (0, 0, 0, 0.0, 0f32);
    for item in text.split("{\"text\": ").skip(1) {
        let t_end = item[1..].find("\", \"seq\"").unwrap() + 1;
        let t: String = serde_unescape(&item[1..t_end]);
        let seq: Vec<u32> = nums(field(item, "\"seq\":"))
            .iter()
            .map(|&x| x as u32)
            .collect();
        let top: Vec<u32> = nums(field(item, "\"top\":"))
            .iter()
            .map(|&x| x as u32)
            .collect();
        let lp: Vec<f64> = nums(field(item, "\"lp\":"));
        let mut mine = vec![BOS];
        mine.extend(m.tokenize(&t));
        let keep = m.max_len - 1;
        if mine.len() > keep {
            mine.drain(..mine.len() - keep);
        }
        if mine == seq {
            seq_ok += 1;
        } else if n < 400 {
            eprintln!("切词不同：{t}\n  我 {mine:?}\n  参 {seq:?}");
        }
        let got = m.predict(&t, 5);
        top1 += usize::from(got[0].0 == top[0]);
        top5 += got.iter().filter(|g| top[..5].contains(&g.0)).count() as f64 / 5.0;
        if let Some(p) = top.iter().position(|&x| x == got[0].0) {
            maxerr = maxerr.max((got[0].1.ln() - lp[p] as f32).abs());
        }
        n += 1;
    }
    println!(
        "{n} 条：切词一致 {seq_ok}，首位一致 {:.1}%，前 5 重合 {:.1}%，首位对数概率最大误差 {maxerr:.4}",
        top1 as f64 / n as f64 * 100.0,
        top5 / n as f64 * 100.0
    );
    assert_eq!(seq_ok, n, "切词口径与训练不一致");
}

/// json 字符串里只会出现 `\"` 与 `\\` 两种转义（ensure_ascii=False）。
fn serde_unescape(s: &str) -> String {
    s.replace("\\\"", "\"").replace("\\\\", "\\")
}

/// 端上耗时：逐字打一句（前文每次追加，走 KV 缓存）与挪光标（前文换了，整段重算）。
/// `WIND_ASSOC_NN_BENCH=assoc_nn.bin cargo test --release -p wind-assoc nn::tests::latency -- --ignored --nocapture`
#[test]
#[ignore = "需要导出的模型，手动跑"]
fn latency() {
    let Ok(bin) = std::env::var("WIND_ASSOC_NN_BENCH") else {
        eprintln!("跳过：未设 WIND_ASSOC_NN_BENCH");
        return;
    };
    let t = std::time::Instant::now();
    let m = NnModel::parse(&std::fs::read(bin).unwrap()).unwrap();
    println!("载入 {:.0} ms", t.elapsed().as_secs_f64() * 1e3);
    let sents = [
        "我们今天下午去公园散步，顺便买点水果回来吧",
        "这家店的外卖送得很快，味道也不错，下次还会再点",
        "根据最新的统计数据，今年第三季度的经济增长率有所回升",
        "你明天有空吗？我想请你帮我看一下这份报告",
    ];
    let pct = |v: &mut Vec<f64>, p: f64| {
        v.sort_by(f64::total_cmp);
        v[((v.len() - 1) as f64 * p) as usize]
    };
    let (mut typing, mut cold) = (Vec::new(), Vec::new());
    for _ in 0..20 {
        for s in sents {
            let chars: Vec<char> = s.chars().collect();
            for k in 1..=chars.len() {
                let ctx: String = chars[..k].iter().collect();
                let t = std::time::Instant::now();
                std::hint::black_box(m.next_texts(&ctx, NN_TOPK));
                typing.push(t.elapsed().as_secs_f64() * 1e3);
            }
            // 挪光标：换成另一句的前半截，缓存作废
            for k in (4..chars.len()).step_by(5) {
                let ctx: String = chars[..k].iter().collect();
                let _ = m.predict("清空缓存", 1);
                let t = std::time::Instant::now();
                std::hint::black_box(m.next_texts(&ctx, NN_TOPK));
                cold.push(t.elapsed().as_secs_f64() * 1e3);
            }
        }
    }
    println!(
        "逐字打字 n={} P50 {:.3} ms P99 {:.3} ms；挪光标整段重算 n={} P50 {:.3} ms P99 {:.3} ms",
        typing.len(),
        pct(&mut typing, 0.5),
        pct(&mut typing, 0.99),
        cold.len(),
        pct(&mut cold, 0.5),
        pct(&mut cold, 0.99)
    );
}
