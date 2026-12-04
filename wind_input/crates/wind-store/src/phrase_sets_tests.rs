use super::*;

fn store(tag: &str) -> Store {
    let p = std::env::temp_dir().join(format!("wind_pset_{tag}-{}.redb", std::process::id()));
    let _ = std::fs::remove_file(&p);
    let _ = std::fs::remove_dir_all(crate::store::derived_text_dir(&p));
    Store::open(&p).unwrap()
}

const SET: &str = "name = \"常用\"\nversion = \"1\"\n\n[[phrases]]\ncode = \"a\"\ntext = \"甲\"\n\n[[phrases]]\ncode = \"b\"\ntext = \"乙\"\nweight = 5\n";

fn origin() -> Origin {
    Origin {
        kind: "market".into(),
        market_id: "m1".into(),
        version: "1".into(),
        ..Origin::default()
    }
}

#[test]
fn parse_doc_counts_entries_and_rejects_bad_input() {
    let d = parse_doc(SET).unwrap();
    assert_eq!((d.name.as_str(), d.version.as_str()), ("常用", "1"));
    assert_eq!(
        d.rows.iter().map(|r| r.text.as_str()).collect::<Vec<_>>(),
        ["甲", "乙"]
    );
    assert_eq!(d.rows[1].code, "b");
    assert!(parse_doc("[[phrases]\n").is_err(), "坏 toml");
    assert!(parse_doc("[[phrases]]\ncode = \"a\"\n").is_err(), "缺 text");
    assert!(parse_importable("name = \"x\"\n").is_err(), "0 条");
    assert!(parse_doc("name = \"x\"\n").unwrap().rows.is_empty());
}

#[test]
fn unregistered_file_is_disabled_and_missing_file_ignored() {
    let s = store("unreg");
    let root = s.user_text_dir().to_path_buf();
    std::fs::create_dir_all(dir(&root)).unwrap();
    std::fs::write(source_path(&root, "b"), SET).unwrap();
    std::fs::write(source_path(&root, "a"), SET).unwrap();
    std::fs::write(dir(&root).join("note.txt"), "").unwrap();
    std::fs::write(
        index_path(&root),
        "[[set]]\nid = \"a\"\nenabled = true\n\n[[set]]\nid = \"gone\"\nenabled = true\n",
    )
    .unwrap();
    let regs = registrations(&root);
    assert_eq!(
        regs.iter()
            .map(|r| (r.id.as_str(), r.enabled))
            .collect::<Vec<_>>(),
        [("a", true), ("b", false)]
    );
    assert_eq!(
        s.enabled_phrase_sets()
            .iter()
            .map(|e| e.id.as_str())
            .collect::<Vec<_>>(),
        ["a"]
    );
}

#[test]
fn import_then_list_and_errors() {
    let s = store("import");
    let n = s
        .import_phrase_set("t", "", SET, Some(origin()), false)
        .unwrap();
    assert_eq!(n, 2);
    let list = s.list_phrase_sets().unwrap();
    let i = &list[0];
    assert_eq!((i.id.as_str(), i.label.as_str()), ("t", "常用"));
    assert!(!i.enabled && i.entries == 2 && i.file == "phrase_sets/t.phrases.toml");
    assert_eq!(i.rows.len(), 2);
    assert_eq!(
        i.origin.as_ref().unwrap().sha256.len(),
        64,
        "sha256 按落盘正文算"
    );
    assert!(!i.modified);
    assert!(
        s.import_phrase_set("t", "", SET, None, true).is_err(),
        "重名"
    );
    assert!(s.import_phrase_set("../x", "", SET, None, true).is_err());
    assert!(
        s.import_phrase_set("p", "", "[[phrases]\n", None, true)
            .is_err()
    );
    assert!(
        s.import_phrase_set("p", "", "name = \"x\"\n", None, true)
            .is_err()
    );
    assert!(!source_path(s.user_text_dir(), "p").exists());
}

#[test]
fn import_name_fills_only_when_content_has_none() {
    let s = store("name");
    let bare = "[[phrases]]\ncode = \"a\"\ntext = \"甲\"\n";
    s.import_phrase_set("x", "给定名", bare, None, true)
        .unwrap();
    s.import_phrase_set("y", "给定名", SET, None, true).unwrap();
    s.import_phrase_set("z", "", bare, None, true).unwrap();
    let labels: Vec<_> = s
        .list_phrase_sets()
        .unwrap()
        .into_iter()
        .map(|i| i.label)
        .collect();
    assert_eq!(labels, ["给定名", "常用", "z"]);
}

#[test]
fn modified_compares_origin_sha256() {
    let s = store("modified");
    s.import_phrase_set("a", "", SET, Some(origin()), true)
        .unwrap();
    assert!(!s.list_phrase_sets().unwrap()[0].modified);
    let p = source_path(s.user_text_dir(), "a");
    let mut t = std::fs::read_to_string(&p).unwrap();
    t.push_str("\n[[phrases]]\ncode = \"c\"\ntext = \"丙\"\n");
    std::fs::write(&p, t).unwrap();
    let i = &s.list_phrase_sets().unwrap()[0];
    assert!(i.modified && i.entries == 3);
    // 调用方给的 sha256 不作数
    s.replace_phrase_set(
        "a",
        SET,
        Some(Origin {
            sha256: "forged".into(),
            ..origin()
        }),
    )
    .unwrap();
    assert!(!s.list_phrase_sets().unwrap()[0].modified);
}

#[test]
fn replace_keeps_switch_and_name_and_requires_existing() {
    let s = store("replace");
    assert!(s.replace_phrase_set("a", SET, None).is_err());
    s.import_phrase_set("a", "", SET, Some(origin()), true)
        .unwrap();
    let n = s
        .replace_phrase_set("a", "[[phrases]]\ncode = \"c\"\ntext = \"丙\"\n", None)
        .unwrap();
    assert_eq!(n, 1);
    let i = &s.list_phrase_sets().unwrap()[0];
    assert!(i.enabled && i.origin.is_none());
    assert_eq!(i.label, "常用", "新正文没有 name 沿用旧的");
    assert!(s.replace_phrase_set("a", "name = \"x\"\n", None).is_err());
}

#[test]
fn enable_round_trip_and_delete() {
    let s = store("switch");
    let root = s.user_text_dir().to_path_buf();
    s.import_phrase_set("a", "", SET, None, false).unwrap();
    assert!(s.enabled_phrase_sets().is_empty());
    s.set_phrase_set_enabled("a", true).unwrap();
    let on = s.enabled_phrase_sets();
    assert_eq!((on[0].id.as_str(), on[0].label.as_str()), ("a", "常用"));
    assert!(s.set_phrase_set_enabled("nope", true).is_err());
    s.delete_phrase_set("a").unwrap();
    assert!(!source_path(&root, "a").exists());
    assert!(registrations(&root).is_empty());
    let idx = std::fs::read_to_string(index_path(&root)).unwrap();
    assert!(!idx.contains("id = \"a\""));
    assert!(s.delete_phrase_set("a").is_err());
}

#[test]
fn fingerprint_and_changed_follow_files() {
    let s = store("fp");
    let root = s.user_text_dir().to_path_buf();
    assert!(!s.phrase_sets_changed(), "没取过基线只记下");
    s.import_phrase_set("a", "", SET, None, true).unwrap();
    assert!(s.phrase_sets_changed());
    assert!(!s.phrase_sets_changed(), "报过一次后不重复");
    let f0 = fingerprint(&root);
    std::fs::write(source_path(&root, "a"), format!("{SET}\n# x\n")).unwrap();
    assert_ne!(fingerprint(&root), f0);
    s.enabled_phrase_sets();
    assert!(!s.phrase_sets_changed(), "取过启用集即更新基线");
}

#[test]
fn corrupt_index_disables_all() {
    let s = store("corrupt");
    let root = s.user_text_dir().to_path_buf();
    s.import_phrase_set("a", "", SET, None, true).unwrap();
    std::fs::write(index_path(&root), "[[set\n").unwrap();
    assert!(s.enabled_phrase_sets().is_empty());
    assert!(!s.list_phrase_sets().unwrap()[0].enabled);
}
