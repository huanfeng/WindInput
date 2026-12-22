//! 候选文字按宽度截断（末尾 / 中间省略）。`MockText` 字号 10：每个码位宽 6、每格高 12。

use super::*;
use crate::text::MockText;
use wind_ui_types::SpanStyle;

fn st() -> TextStyle<'static> {
    TextStyle::new(10.0)
}

/// 用给定的末尾保留字数与直立位跑 `f`。
fn with_input<R>(keep_tail: u32, upright: bool, f: impl FnOnce(&CandidateSceneInput) -> R) -> R {
    let theme = wind_theme::Resolved::default();
    let text = MockText::new("", 10.0).unwrap();
    let opts = CandidateSceneOptions {
        truncate_keep_tail: keep_tail,
        ..Default::default()
    };
    let inp = CandidateSceneInput {
        candidates: &[],
        preedit: "",
        preedit_caret: 0,
        mode_label: "",
        selected: 0,
        hover: -1,
        page: 1,
        total_pages: 1,
        grid: None,
        vertical: upright,
        rotated: upright,
        upright,
        preedit_embedded: false,
        above: false,
        theme: &theme,
        base_font_logical: 10.0,
        scale: 1.0,
        screen_extent_px: Some((1920, 1080)),
        text_renderer: &text,
        opts: &opts,
    };
    f(&inp)
}

fn cut(keep_tail: u32, text: &str, max_w: f32) -> String {
    with_input(keep_tail, false, |i| {
        i.truncate_candidate_text(text, &st(), max_w)
    })
}

const TEN: &str = "一二三四五六七八九十";

/// 默认（0）仍是末尾省略，与 truncate_text_for_width 逐字相同。
#[test]
fn zero_keeps_end_ellipsis() {
    assert_eq!(cut(0, TEN, 30.0), "一二三四…");
    with_input(0, false, |i| {
        assert_eq!(
            i.truncate_candidate_text(TEN, &st(), 30.0),
            i.truncate_text_for_width(TEN, &st(), 30.0)
        );
    });
}

/// 中间省略：末尾保留配置的字数，头部吃满剩余宽度，总宽不超预算。
#[test]
fn middle_keeps_tail() {
    assert_eq!(cut(1, TEN, 30.0), "一二三…十");
    assert_eq!(cut(2, TEN, 30.0), "一二…九十");
    // 半像素容差内算放得下，与末尾省略同口径。
    assert_eq!(cut(1, TEN, 29.6), "一二三…十");
}

/// 放得下不动，不管配了什么。
#[test]
fn fits_unchanged() {
    assert_eq!(cut(2, TEN, 60.0), TEN);
    assert_eq!(cut(2, "", 1.0), "");
}

/// 预算紧时先减尾巴，头部至少一个字；连「1 + … + 1」都放不下时退回末尾省略。
#[test]
fn tight_budget_shrinks_tail_then_falls_back() {
    assert_eq!(cut(3, TEN, 18.0), "一…十");
    assert_eq!(cut(3, TEN, 12.0), "一…");
    // 预算被行内其它成员吃光（<= 0）的语义同末尾省略：截到最短。
    assert_eq!(cut(3, TEN, 0.0), "一…");
    assert_eq!(cut(3, TEN, -5.0), "一…");
}

/// 字太少没有「中间」可省（两个字）时退回末尾省略。
#[test]
fn two_units_fall_back_to_end() {
    assert_eq!(cut(1, "一二", 6.0), "一…");
}

/// 尾段按字素簇取：emoji ZWJ 序列、组合符整簇保留，不切出半个字形。
#[test]
fn tail_is_a_whole_grapheme() {
    let family = "👨\u{200D}👩\u{200D}👧"; // 5 个码位，mock 宽 30
    let text = format!("abcdefgh{family}");
    assert_eq!(cut(1, &text, 54.0), format!("abc…{family}"));
    let e = "e\u{301}";
    let text = format!("abcdefgh{e}");
    assert_eq!(cut(1, &text, 36.0), format!("abc…{e}"));
}

/// 直立态按格高量（每格 12，省略号也占一格），尾段同样保留。
#[test]
fn upright_middle_measures_cell_heights() {
    let up =
        |keep: u32, w: f32| with_input(keep, true, |i| i.truncate_candidate_text(TEN, &st(), w));
    assert_eq!(up(1, 48.0), "一二…十");
    assert_eq!(up(0, 48.0), "一二三…", "0 = 直立态原有的末尾省略");
    assert_eq!(up(1, 24.0), "一…", "放不下 1 + … + 1 退回末尾省略");
    assert_eq!(up(1, 120.0), TEN);
}

/// 带样式正文：尾段的区间跟着平移；有拼音提示时整段去掉提示再截。
#[test]
fn styled_middle_keeps_tail_spans_and_drops_hints() {
    let role = |r: &'static str| SpanStyle {
        role: Some(r),
        ..Default::default()
    };
    let mut src = StyledText::new();
    src.push("一二三四五六七八九", &SpanStyle::default());
    src.push("十", &role("x"));
    let out = with_input(1, false, |i| i.truncate_candidate_styled(&src, &st(), 30.0));
    assert_eq!(out.as_str(), "一二三…十");
    let spans: Vec<_> = out
        .spans()
        .iter()
        .map(|s| (s.start, s.end, s.role))
        .collect();
    assert_eq!(spans, vec![(12, 15, Some("x"))]);

    let mut hinted = StyledText::new();
    hinted.push("一二三四五六七八九", &SpanStyle::default());
    hinted.push("(shi)", &role(wind_theme::PINYIN_HINT_ROLE));
    hinted.push("十", &SpanStyle::default());
    let out = with_input(1, false, |i| {
        i.truncate_candidate_styled(&hinted, &st(), 30.0)
    });
    assert_eq!(out.as_str(), "一二三…十");
}
