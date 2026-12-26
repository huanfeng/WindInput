use super::*;
use crate::{AssocHit, AssocSource};

fn dict(words: &'static [&'static str]) -> impl Fn(&str) -> Option<bool> {
    move |w| Some(words.contains(&w))
}

fn word_of<'a>(before: &'a str, words: &'static [&'static str]) -> Option<&'a str> {
    split_cursor_word(before, dict(words)).map(|cw| &before[cw.at..])
}

/// 光标前取最长的已知词，不是最后一个字：「今天|」当成「天」会出「天气」的「气」。
#[test]
fn split_takes_longest_known_tail() {
    let words = &["今天", "天气", "我们今天", "北京大学"];
    assert_eq!(word_of("我说今天", words), Some("今天"));
    assert_eq!(word_of("我们今天", words), Some("我们今天"));
    assert_eq!(word_of("去北京大学", words), Some("北京大学"));
    // 找不到多字词就是最后一个字
    assert_eq!(word_of("一个人", words), Some("人"));
}

/// 回看不超过 4 字，且只在末尾的汉字串里找：标点 / 拉丁 / 空白是边界。
#[test]
fn split_stops_at_non_han_and_window() {
    let words = &["天气", "今天天气"];
    assert_eq!(word_of("好，天气", words), Some("天气"));
    assert_eq!(word_of("abc天气", words), Some("天气"));
    assert_eq!(word_of("真是今天天气", words), Some("今天天气"));
}

/// 光标前不是汉字（空、标点、空白、拉丁）不出联想。
#[test]
fn split_none_when_tail_not_han() {
    let words = &["你好"];
    for before in ["", "你好，", "你好 ", "hello", "你好\n"] {
        assert_eq!(split_cursor_word(before, dict(words)), None, "{before:?}");
    }
}

/// 词库没就绪：按最后一个字、标记 unsure（调用方按逐字上屏处理），不要误当成「确定没有词」。
#[test]
fn split_unsure_when_dict_not_ready() {
    let cw = split_cursor_word("我们今天", |_| None).unwrap();
    assert_eq!(&"我们今天"[cw.at..], "天");
    assert!(cw.unsure);
    let cw = split_cursor_word("一个人", dict(&["你好"])).unwrap();
    assert!(!cw.unsure);
}

/// 光标前是单字、与后文能拼成词：落在词中间，不出（「中|国」「我|们」）。
#[test]
fn mid_word_detected_for_single_char() {
    let words = &["中国", "我们", "中国人"];
    assert!(cursor_mid_word("中", "国很大", dict(words), None));
    assert!(cursor_mid_word("我", "们一起", dict(words), None));
    assert!(!cursor_mid_word("中", "，好", dict(words), None));
    assert!(!cursor_mid_word("中", "", dict(words), None));
    assert!(!cursor_mid_word("好", "国", dict(words), None));
}

/// 光标前已是多字词：在词边界上，跨边界巧合成词（「今天|下午」的「天下」）不算词中。
#[test]
fn mid_word_ignored_after_multichar_word() {
    let words = &["今天", "天下", "下午"];
    assert!(!cursor_mid_word("今天", "下午好", dict(words), None));
}

/// 有逐字接续表时按它判：「我|们」是排在前面的接续，算词中；「我|看」虽然「我看」是词条，
/// 但「看」不在前几名，不算（词库里满是这类组合词条）。
#[test]
fn mid_word_uses_ranked_continuations() {
    let words = &["我们", "我看", "我的"];
    let ranked: &[&str] = &["们", "的"];
    assert!(cursor_mid_word("我", "们一起", dict(words), Some(ranked)));
    assert!(!cursor_mid_word("我", "看看", dict(words), Some(ranked)));
    // 排在前面但拼起来不是词（下一词而非接续）：不算
    let ranked: &[&str] = &["们", "觉得"];
    assert!(!cursor_mid_word("我", "觉得", dict(words), Some(ranked)));
}

/// 词库没就绪时放行（宁可出联想，也不因判不了而静默不出）。
#[test]
fn mid_word_passes_when_dict_not_ready() {
    assert!(!cursor_mid_word("中", "国", |_| None, None));
}

fn hit(text: &str, commit: Option<&str>) -> AssocHit {
    AssocHit {
        text: text.into(),
        commit: commit.map(Into::into),
        source: AssocSource::Bigram,
        score: 0,
    }
}

fn texts(hits: &[AssocHit]) -> Vec<&str> {
    hits.iter().map(|h| h.commit_text()).collect()
}

/// 后文开头已有的不给（补上就重复），按上屏文本比（前缀延伸只补后半截）。
#[test]
fn retain_drops_duplicates_of_after() {
    let mut hits = vec![
        hit("们", None),
        hit("都", None),
        hit("中国", Some("国")),
        hit("，", None),
    ];
    retain_for_after(&mut hits, "们一起");
    assert_eq!(texts(&hits), ["都", "国", "，"]);
    let mut hits = vec![hit("中国", Some("国")), hit("间", None)];
    retain_for_after(&mut hits, "国人");
    assert_eq!(texts(&hits), ["间"]);
}

/// 后文开头是标点时不给标点；后文还有正文时不给句末标点（逗号、顿号照给）。
#[test]
fn retain_punct_rules() {
    let all = || {
        vec![
            hit("，", None),
            hit("。", None),
            hit("？", None),
            hit("的", None),
        ]
    };
    let mut hits = all();
    retain_for_after(&mut hits, "。");
    assert_eq!(texts(&hits), ["的"]);
    let mut hits = all();
    retain_for_after(&mut hits, "去公园");
    assert_eq!(texts(&hits), ["，", "的"]);
}

/// 光标在段尾（后文为空）：与上屏后的联想完全一致，一条不动。
#[test]
fn retain_noop_at_end() {
    let mut hits = vec![hit("，", None), hit("。", None), hit("的", None)];
    retain_for_after(&mut hits, "");
    assert_eq!(texts(&hits), ["，", "。", "的"]);
}
