use super::*;

fn e<'a>(text: &'a str, pinyin: Option<&'a str>, weight: Option<i32>) -> DeriveInput<'a> {
    DeriveInput {
        text,
        pinyin,
        weight,
    }
}

fn tier() -> WeightTier {
    WeightTier::from_anchors(100, 1000, 8000, 9999).unwrap()
}

#[test]
fn codetable_emits_every_code_with_tier_weight() {
    let src = [e("中国", None, Some(5000)), e("工人", None, None)];
    let d = derive_codetable(
        &src,
        |w| {
            assert_eq!(w, ["中国", "工人"]);
            vec![vec!["khlg".into(), "khgy".into()], vec!["aawy".into()]]
        },
        Some(&tier()),
    );
    let t = tier();
    assert_eq!(
        d.rows,
        vec![
            ("中国".into(), "khlg".into(), 1000),
            ("中国".into(), "khgy".into(), 1000),
            ("工人".into(), "aawy".into(), t.to_scheme(TIER_DEFAULT)),
        ]
    );
    assert_eq!(d.failed, 0);
}

#[test]
fn codetable_counts_unencodable_and_dedups_texts() {
    let src = [
        e("甲", None, Some(3000)),
        e("甲", None, Some(9000)),
        e("乙", None, None),
    ];
    let mut seen = Vec::new();
    let d = derive_codetable(
        &src,
        |w| {
            seen = w.iter().map(|s| s.to_string()).collect();
            vec![vec!["a".into()], vec![]]
        },
        Some(&tier()),
    );
    assert_eq!(seen, ["甲", "乙"], "同一文字只出码一次");
    assert_eq!(d.failed, 1);
    assert_eq!(
        d.rows,
        vec![("甲".into(), "a".into(), tier().to_scheme(9000))]
    );
}

#[test]
fn pinyin_uses_explicit_pinyin_without_generating() {
    let src = [
        e("银行", Some("yin hang"), Some(5000)),
        e("行人", None, None),
    ];
    let d = derive_pinyin(
        &src,
        false,
        |w, o| {
            assert_eq!(w, ["行人"], "带拼音的词不注音");
            assert!(o.alternates && !o.as_name);
            vec![vec!["xing ren".into(), "hang ren".into()]]
        },
        Some(&tier()),
    );
    let dw = tier().to_scheme(TIER_DEFAULT);
    assert_eq!(
        d.rows,
        vec![
            ("银行".into(), "yin hang".into(), 1000),
            ("行人".into(), "xing ren".into(), dw),
            ("行人".into(), "hang ren".into(), dw / 2),
        ]
    );
}

#[test]
fn pinyin_name_category_passes_as_name_and_counts_failures() {
    let src = [e("曾国藩", None, None), e("某", None, None)];
    let d = derive_pinyin(
        &src,
        true,
        |_, o| {
            assert!(o.as_name);
            vec![vec!["zeng guo fan".into()], vec![]]
        },
        None,
    );
    assert_eq!(d.failed, 1);
    assert_eq!(
        d.rows,
        vec![("曾国藩".into(), "zeng guo fan".into(), TIER_DEFAULT)]
    );
}

#[test]
fn pinyin_skips_callback_when_all_explicit() {
    let src = [e("银行", Some("yin hang"), None)];
    let d = derive_pinyin(&src, false, |_, _| panic!("不该注音"), None);
    assert_eq!(d.rows.len(), 1);
}

#[test]
fn weights_without_anchors_clamp_tier() {
    assert_eq!(scheme_weight(None, Some(-5)), 0);
    assert_eq!(scheme_weight(None, Some(20000)), 10_000);
    assert_eq!(scheme_weight(None, None), TIER_DEFAULT);
    assert_eq!(scheme_weight(Some(&tier()), Some(0)), 0, "≤0 沉底");
}

#[test]
fn alternate_weight_never_exceeds_primary() {
    for w in [-3, 0, 1, 2, 7, 1000] {
        assert!(alternate_weight(w) <= w, "{w}");
    }
}

#[test]
fn render_and_read_meta_round_trip() {
    let d = Derived {
        rows: vec![("中国".to_string(), "khlg".to_string(), 10)],
        failed: 2,
    };
    let s = render_derived("计\"算机\n", "abc123", &d);
    assert!(s.contains("name: \"计算机\""));
    assert!(s.ends_with("...\n中国\tkhlg\t10\n"));
    let dir = std::env::temp_dir().join(format!("wi-derive-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let p = dir.join("x.dict.yaml");
    std::fs::write(&p, &s).unwrap();
    assert_eq!(
        read_derived_meta(&p),
        Some(DerivedMeta {
            key: "abc123".into(),
            rows: 1,
            failed: 2
        })
    );
    assert_eq!(read_derived_meta(&dir.join("none.dict.yaml")), None);
    let _ = std::fs::remove_dir_all(&dir);
}
