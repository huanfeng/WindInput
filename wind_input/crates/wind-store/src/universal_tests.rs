use super::*;

fn store(tag: &str) -> Store {
    let p = std::env::temp_dir().join(format!("wind_univ_{tag}-{}.redb", std::process::id()));
    let _ = std::fs::remove_file(&p);
    let _ = std::fs::remove_dir_all(crate::store::derived_text_dir(&p));
    Store::open(&p).unwrap()
}

fn ue(text: &str, pinyin: Option<&str>, weight: Option<i32>) -> UEntry {
    UEntry {
        text: text.into(),
        pinyin: pinyin.map(Into::into),
        weight,
    }
}

fn dict(name: &str, entries: Vec<UEntry>) -> UDict {
    UDict {
        name: name.into(),
        version: "1".into(),
        group: String::new(),
        category: Category::General,
        entries,
        bad_lines: 0,
    }
}

#[test]
fn parse_explicit_columns() {
    let d = parse(
        "# c\n---\nname: \"术语\"\nversion: \"2026.12.01\"\nkind: universal\ncategory: name\n\
         columns: [text, weight, pinyin]\n...\n深度求索\t6000\tshen du qiu suo\n强依赖\t3000\n",
    );
    assert_eq!(d.name, "术语");
    assert_eq!(d.version, "2026.12.01");
    assert_eq!(d.category, Category::Name);
    assert_eq!(
        d.entries,
        [
            ue("深度求索", Some("shen du qiu suo"), Some(6000)),
            ue("强依赖", None, Some(3000))
        ]
    );
    assert_eq!(d.bad_lines, 0);
}

#[test]
fn parse_infers_columns_when_omitted() {
    let d = parse(
        "---\nname: x\nkind: universal\n...\n词一\t100\n词二\tci er\n词三\tci san\t-5\n\
         词四\t\t300\n词五\n# 注释\n\n",
    );
    assert_eq!(
        d.entries,
        [
            ue("词一", None, Some(100)),
            ue("词二", Some("ci er"), None),
            ue("词三", Some("ci san"), Some(-5)),
            ue("词四", None, Some(300)),
            ue("词五", None, None),
        ]
    );
    assert_eq!(d.bad_lines, 0);
}

#[test]
fn parse_without_header_is_all_body() {
    let d = parse("词\t5\n");
    assert_eq!(d.entries, [ue("词", None, Some(5))]);
    assert_eq!(d.name, "");
}

#[test]
fn bad_pinyin_and_weight_count_as_bad_lines() {
    let d = parse("---\nname: x\n...\n好\thao3\n好\thao\t12x\n\t5\n好\thao\n");
    assert_eq!(d.entries, [ue("好", Some("hao"), None)]);
    assert_eq!(d.bad_lines, 3);
}

#[test]
fn pinyin_is_normalized() {
    assert_eq!(normalize_pinyin("  Nü  HAO "), Some("nv hao".into()));
    assert_eq!(normalize_pinyin("xi'an"), Some("xi an".into()));
    assert_eq!(normalize_pinyin("lv"), Some("lv".into()));
    assert_eq!(normalize_pinyin("a1"), None);
    assert_eq!(normalize_pinyin("你好"), None);
    assert_eq!(normalize_pinyin("  "), None);
}

#[test]
fn wordlist_uses_given_name() {
    let d = parse_wordlist("甲\n乙\tyi\t7\n", "词表");
    assert_eq!(d.name, "词表");
    assert_eq!(
        d.entries,
        [ue("甲", None, None), ue("乙", Some("yi"), Some(7))]
    );
}

/// 经典 Mac 行尾（孤立 `\r`）：不归一的话整份算一行，带 `#` 注释头的文件会被整个当成注释。
#[test]
fn lone_cr_line_endings_parse_like_lf() {
    let text = "# 注释\r---\rname: x\r...\r词一\t100\r词二\tci er\r";
    assert!(is_universal_format(text));
    let d = parse(text);
    assert_eq!(d.name, "x");
    assert_eq!(
        d.entries,
        [ue("词一", None, Some(100)), ue("词二", Some("ci er"), None)]
    );

    let w = parse_wordlist("\u{feff}甲\r乙\tyi\t7\r", "词表");
    assert!(!is_universal_format("\u{feff}甲\r乙\tyi\t7\r"));
    assert_eq!(
        w.entries,
        [ue("甲", None, None), ue("乙", Some("yi"), Some(7))]
    );
}

#[test]
fn render_parse_round_trip() {
    let d = UDict {
        name: "带\"引号\"".into(),
        version: String::new(),
        group: "人名".into(),
        category: Category::Name,
        entries: vec![
            ue("甲", Some("jia"), Some(10)),
            ue("乙", None, Some(-1)),
            ue("丙", Some("bing"), None),
            ue("丁", None, None),
        ],
        bad_lines: 0,
    };
    let text = render(&d);
    assert!(text.starts_with("# 清风输入法通用词库\n---\n"));
    assert!(text.contains("columns: [text, pinyin, weight]\n...\n"));
    assert!(text.contains("乙\t\t-1\n") && text.contains("丁\t\t\n"));
    assert!(!text.contains("version:"));
    assert_eq!(parse(&text), d);
}

#[test]
fn unregistered_file_is_disabled_and_missing_file_ignored() {
    let s = store("unreg");
    let root = s.user_text_dir().to_path_buf();
    std::fs::create_dir_all(dir(&root)).unwrap();
    std::fs::write(source_path(&root, "b"), render(&dict("B", vec![]))).unwrap();
    std::fs::write(source_path(&root, "a"), render(&dict("A", vec![]))).unwrap();
    std::fs::write(dir(&root).join("bad:id.dict.yaml"), "").unwrap_or(());
    std::fs::write(dir(&root).join("note.txt"), "").unwrap();
    std::fs::write(
        index_path(&root),
        "[[dict]]\nid = \"a\"\nenabled = true\noff_schemas = [\"wubi\"]\n\n[[dict]]\nid = \"gone\"\nenabled = true\n",
    )
    .unwrap();
    let regs = registrations(&root);
    assert_eq!(
        regs.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(),
        ["a", "b"]
    );
    assert!(regs[0].enabled && regs[0].off_schemas == ["wubi"]);
    assert!(!regs[1].enabled);
}

#[test]
fn corrupt_index_disables_all_and_reports() {
    let s = store("badidx");
    let root = s.user_text_dir().to_path_buf();
    s.import_universal("a", &dict("A", vec![ue("甲", None, None)]), None, true)
        .unwrap();
    assert!(registrations(&root)[0].enabled);
    std::fs::write(index_path(&root), "not = [valid").unwrap();
    assert!(registrations(&root).iter().all(|r| !r.enabled));
    assert!(
        issues::list_under(&index_path(&root))
            .iter()
            .any(|i| i.kind == IssueKind::Isolated)
    );
}

#[test]
fn unreadable_index_keeps_last_registrations() {
    let s = store("ioidx");
    let root = s.user_text_dir().to_path_buf();
    s.import_universal("a", &dict("A", vec![]), None, true)
        .unwrap();
    assert!(registrations(&root)[0].enabled);
    let p = index_path(&root);
    std::fs::remove_file(&p).unwrap();
    std::fs::create_dir(&p).unwrap();
    assert!(registrations(&root)[0].enabled, "读不了沿用上次");
}

#[test]
fn import_then_list_and_duplicate_id_errors() {
    let s = store("import");
    let origin = Origin {
        kind: "market".into(),
        market_id: "m1".into(),
        version: "1".into(),
        sha256: String::new(),
        url: String::new(),
    };
    let n = s
        .import_universal(
            "t",
            &dict(
                "术语",
                vec![
                    ue("甲", Some("jia"), Some(5)),
                    ue("甲", Some("jia"), Some(9)),
                    ue("甲", Some("jia3x"[..3].into()), None),
                    ue("乙", None, None),
                ],
            ),
            Some(origin.clone()),
            false,
        )
        .unwrap();
    assert_eq!(n, 2, "同文字同拼音去重");
    let list = s.list_universal().unwrap();
    assert_eq!(list.len(), 1);
    let i = &list[0];
    assert_eq!((i.id.as_str(), i.label.as_str()), ("t", "术语"));
    assert!(!i.enabled && i.entries == 2 && i.file == "universal/t.dict.yaml");
    let got = i.origin.clone().unwrap();
    assert_eq!(
        (got.kind, got.market_id, got.version),
        (origin.kind, origin.market_id, origin.version)
    );
    assert_eq!(got.sha256.len(), 64, "sha256 按落盘正文算");
    assert_eq!(s.universal_entries("t").unwrap().entries[0].weight, Some(9));
    assert!(
        s.import_universal("t", &dict("x", vec![]), None, true)
            .is_err()
    );
    assert!(
        s.import_universal("../x", &dict("x", vec![]), None, true)
            .is_err()
    );
    assert!(
        s.import_universal(
            "p",
            &dict("x", vec![ue("甲", Some("jia3"), None)]),
            None,
            true
        )
        .is_err(),
        "坏拼音不写"
    );
    assert!(!source_path(s.user_text_dir(), "p").exists());
}

#[test]
fn modified_compares_origin_sha256() {
    let s = store("modified");
    let root = s.user_text_dir().to_path_buf();
    let d = dict("A", vec![ue("甲", None, None)]);
    let sha = sha256_hex(render(&d).as_bytes());
    let origin = Origin {
        sha256: sha.clone(),
        ..Origin::default()
    };
    s.import_universal("a", &d, Some(origin.clone()), true)
        .unwrap();
    assert!(!s.list_universal().unwrap()[0].modified);
    s.write_universal_entries("a", vec![ue("甲", None, None), ue("乙", None, None)])
        .unwrap();
    assert!(s.list_universal().unwrap()[0].modified);
    // 调用方给的 sha256 不作数，按落盘正文重算
    s.replace_universal(
        "a",
        &d,
        Some(Origin {
            sha256: "forged".into(),
            ..Origin::default()
        }),
    )
    .unwrap();
    assert!(!s.list_universal().unwrap()[0].modified);
    s.replace_universal("a", &d, Some(origin)).unwrap();
    assert!(!s.list_universal().unwrap()[0].modified);
    assert_eq!(registrations(&root)[0].origin.as_ref().unwrap().sha256, sha);
}

#[test]
fn replace_keeps_switches_and_requires_existing() {
    let s = store("replace");
    let root = s.user_text_dir().to_path_buf();
    assert!(s.replace_universal("a", &dict("A", vec![]), None).is_err());
    s.import_universal("a", &dict("A", vec![]), None, true)
        .unwrap();
    s.set_universal_scope("a", vec!["wubi".into()]).unwrap();
    let n = s
        .replace_universal("a", &dict("A2", vec![ue("甲", None, None)]), None)
        .unwrap();
    assert_eq!(n, 1);
    let r = &registrations(&root)[0];
    assert!(r.enabled && r.off_schemas == ["wubi"]);
    assert_eq!(s.list_universal().unwrap()[0].label, "A2");
}

#[test]
fn enable_and_scope_round_trip_and_keep_unknown_keys() {
    let s = store("switch");
    let root = s.user_text_dir().to_path_buf();
    s.import_universal("a", &dict("A", vec![]), None, false)
        .unwrap();
    s.set_universal_enabled("a", true).unwrap();
    s.set_universal_scope("a", vec!["z".into(), "b".into(), "z".into()])
        .unwrap();
    let r = &registrations(&root)[0];
    assert!(r.enabled);
    assert_eq!(r.off_schemas, ["b", "z"]);
    // 手加的未知键 / 未知表在改写后仍在
    let p = index_path(&root);
    let text = std::fs::read_to_string(&p).unwrap();
    std::fs::write(
        &p,
        format!(
            "future = 1\n{}\nnote = \"keep\"\n",
            text.replace("[[dict]]", "[[dict]]\nextra = 7")
        ),
    )
    .unwrap();
    s.set_universal_enabled("a", false).unwrap();
    let after = std::fs::read_to_string(&p).unwrap();
    assert!(
        after.contains("future = 1") && after.contains("extra = 7"),
        "{after}"
    );
    s.set_universal_scope("a", vec![]).unwrap();
    assert!(registrations(&root)[0].off_schemas.is_empty());
    assert!(s.set_universal_enabled("nope", true).is_err());
}

#[test]
fn delete_removes_file_and_registration() {
    let s = store("delete");
    let root = s.user_text_dir().to_path_buf();
    s.import_universal("a", &dict("A", vec![]), None, true)
        .unwrap();
    s.import_universal("b", &dict("B", vec![]), None, true)
        .unwrap();
    s.delete_universal("a").unwrap();
    assert!(!source_path(&root, "a").exists());
    let idx = std::fs::read_to_string(index_path(&root)).unwrap();
    assert!(!idx.contains("\"a\"") && idx.contains("\"b\""), "{idx}");
    assert!(s.delete_universal("a").is_err());
    // 同 id 重新导入不继承旧登记
    s.import_universal("a", &dict("A", vec![]), None, false)
        .unwrap();
    assert!(!registrations(&root)[0].enabled);
}

#[test]
fn write_entries_keeps_head() {
    let s = store("write");
    let mut d = dict("人名", vec![ue("甲", None, None)]);
    d.category = Category::Name;
    s.import_universal("n", &d, None, true).unwrap();
    s.write_universal_entries("n", vec![ue("乙", Some("Yi"), Some(3))])
        .unwrap();
    let got = s.universal_entries("n").unwrap();
    assert_eq!(
        (got.name.as_str(), got.version.as_str(), got.category),
        ("人名", "1", Category::Name)
    );
    assert_eq!(got.entries, [ue("乙", Some("yi"), Some(3))]);
    assert!(
        s.write_universal_entries("n", vec![ue("a\tb", None, None)])
            .is_err()
    );
}

#[test]
fn fingerprint_changes_with_source_and_index() {
    let s = store("fp");
    let root = s.user_text_dir().to_path_buf();
    let f0 = fingerprint(&root);
    s.import_universal("a", &dict("A", vec![]), None, false)
        .unwrap();
    let f1 = fingerprint(&root);
    assert_ne!(f0, f1);
    s.set_universal_enabled("a", true).unwrap();
    let f2 = fingerprint(&root);
    assert_ne!(f1, f2);
    s.write_universal_entries("a", vec![ue("甲", None, None)])
        .unwrap();
    assert_ne!(f2, fingerprint(&root));
}

#[test]
fn text_starting_with_hash_is_rejected() {
    let s = store("hash");
    assert!(
        s.import_universal("h", &dict("H", vec![ue("#号", None, None)]), None, true)
            .is_err()
    );
}
