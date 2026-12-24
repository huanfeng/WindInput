use super::*;

// 修改一行时不能重排其他行或拆散家庭、肤色和键帽序列。
#[test]
fn preserves_unrelated_lines_and_combining_sequences() {
    let old = "\u{feff}# comment\r\n一\t一 ① ⑴\r测试\t🚗\n尾\t#";
    let new = update(old, "测试", "测试", "👨‍👩‍👧‍👦 1️⃣ 🧑🏽‍💻 1️⃣").unwrap();
    assert_eq!(
        new,
        "\u{feff}# comment\r\n一\t一 ① ⑴\r测试\t👨‍👩‍👧‍👦 1️⃣ 🧑🏽‍💻\n尾\t#"
    );
    assert_eq!(parse_opencc(&new)[1].1, ["👨‍👩‍👧‍👦", "1️⃣", "🧑🏽‍💻"]);
}
// 未改内容时保留原行，换位后也要能读回嵌入的全角空格。
#[test]
fn unchanged_opencc_entry_keeps_original_bytes() {
    let raw = "\u{feff}# keep\r\n测试\t测试  甲　乙  丙 \r\n";
    assert_eq!(update(raw, "测试", "测试", "甲　乙 丙").unwrap(), raw);
    let changed = update(raw, "测试", "测试", "丙 甲　乙").unwrap();
    assert_eq!(parse_opencc(&changed)[0].1, ["丙", "甲　乙"]);
}

// 拒绝歧义行、重名和非法输入，避免丢失词条或注入新行。
#[test]
fn rejects_lossy_edits() {
    let old = "一\t①\n二\t②\n一\t⑴\n";
    for (from, to, v) in [
        ("一", "一", "1"),
        ("二", "一", "1"),
        ("三", "四", "4"),
        ("", "#", "3"),
        ("", "三", "x\ty"),
        ("", "三", " "),
    ] {
        assert!(update(old, from, to, v).is_err());
    }
}
// 不允许把注释、分组标记或无有效候选的行改写成普通词条。
#[test]
fn protected_lines_cannot_be_renamed() {
    for key in ["# comment", "----------分组", "仅有原词"] {
        let line = format!("{key}\t{key}\r\n");
        assert!(update(&line, key, "新词", "📝").is_err());
    }
    assert!(update("# 注释\t📌\n", "# 注释", "新词", "📝").is_err());
}
// OpenCC 会跳过与原词相同的首项，用户明确添加该项时仍应读得回来。
#[test]
fn add_keeps_real_leading_key() {
    let s = update("原词\tA", "", "新增", "新增 B").unwrap();
    assert_eq!(parse_opencc(&s)[1].1, ["新增", "B"]);
}

// 首、中、末行分别覆盖 BOM、混合换行和末行没有换行符。
#[test]
fn delete_preserves_every_other_byte() {
    let raw = "\u{feff}首\t①\r\n# 注释\r中\t甲　乙\n\n尾\t🔎";
    assert_eq!(
        remove_entry(raw, "首").unwrap(),
        "\u{feff}# 注释\r中\t甲　乙\n\n尾\t🔎"
    );
    assert_eq!(
        remove_entry(raw, "中").unwrap(),
        "\u{feff}首\t①\r\n# 注释\r\n尾\t🔎"
    );
    assert_eq!(
        remove_entry(raw, "尾").unwrap(),
        "\u{feff}首\t①\r\n# 注释\r中\t甲　乙\n\n"
    );
    assert_eq!(remove_entry("一\t①\r二\t②", "一").unwrap(), "二\t②");
}

// 表头、注释、只有原词的无效行和分散在多行的词均不可删除。
#[test]
fn delete_rejects_ambiguous_or_protected_entries() {
    let raw = "# 注释\tA\n---分组\tB\n空\t空\n一\t①\n二\t②\n 一\t⑴\n";
    for word in ["", "# 注释", "---分组", "空", "一", "三"] {
        assert!(remove_entry(raw, word).is_err(), "{word}");
    }
}
