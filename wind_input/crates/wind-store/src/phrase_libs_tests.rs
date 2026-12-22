use super::*;

fn store(tag: &str) -> Store {
    let p = std::env::temp_dir().join(format!("wind_plib_{tag}-{}.redb", std::process::id()));
    let _ = std::fs::remove_file(&p);
    let _ = std::fs::remove_dir_all(crate::store::derived_text_dir(&p));
    Store::open(&p).unwrap()
}

fn k(c: &str, t: &str) -> (String, String) {
    (c.into(), t.into())
}

#[test]
fn create_list_rename_delete() {
    let s = store("crud");
    assert!(s.list_phrase_libs().is_empty());
    s.create_phrase_lib("工作").unwrap();
    s.create_phrase_lib("生活").unwrap();
    assert!(s.create_phrase_lib("工作").is_err(), "重名");
    assert!(s.create_phrase_lib("a/b").is_err(), "名字不合法");
    let l = s.list_phrase_libs();
    assert_eq!(
        l.iter().map(|x| x.name.as_str()).collect::<Vec<_>>(),
        ["工作", "生活"]
    );
    assert!(l[0].enabled && l[0].off_schemas.is_empty() && l[0].entries == 0);
    assert_eq!(l[0].file, "phrases/工作.phrases.dict.yaml");

    s.add_phrase_lib_entry("工作", "gs", "公司地址", 0, 1800)
        .unwrap();
    s.set_phrase_lib_enabled("工作", false).unwrap();
    s.rename_phrase_lib("工作", "办公").unwrap();
    let l = s.list_phrase_libs();
    let w = l.iter().find(|x| x.name == "办公").unwrap();
    assert_eq!((w.entries, w.enabled), (1, false), "条目与开关随改名走");
    assert!(s.rename_phrase_lib("办公", "生活").is_err(), "撞名");

    s.delete_phrase_lib("办公").unwrap();
    assert_eq!(s.list_phrase_libs().len(), 1);
    // 同名重建不继承旧开关
    s.create_phrase_lib("办公").unwrap();
    assert!(
        s.list_phrase_libs()
            .iter()
            .find(|x| x.name == "办公")
            .unwrap()
            .enabled
    );
}

#[test]
fn entries_add_update_remove_and_toggle() {
    let s = store("entries");
    s.create_phrase_lib("工作").unwrap();
    s.add_phrase_lib_entry("工作", "gs", "公司地址", 0, 1800)
        .unwrap();
    s.add_phrase_lib_entry("工作", "yx", "a@b.com", 1, 900)
        .unwrap();
    let e = s.phrase_lib_entries("工作").unwrap();
    assert_eq!(
        e.iter().map(|x| x.code.as_str()).collect::<Vec<_>>(),
        ["gs", "yx"]
    );
    assert_eq!((e[1].weight, e[1].position, e[1].enabled), (900, 1, true));

    s.set_phrase_lib_entries_enabled("工作", &[k("yx", "a@b.com")], false)
        .unwrap();
    // 改权重保留停用状态
    s.update_phrase_lib_entry("工作", "yx", "a@b.com", "yx", "a@b.com", 1, 100)
        .unwrap();
    let e = s.phrase_lib_entries("工作").unwrap();
    assert_eq!((e[1].weight, e[1].enabled), (100, false));
    // 改键
    s.update_phrase_lib_entry("工作", "yx", "a@b.com", "mail", "a@b.com", 1, 100)
        .unwrap();
    let codes: Vec<_> = s
        .phrase_lib_entries("工作")
        .unwrap()
        .into_iter()
        .map(|x| x.code)
        .collect();
    assert_eq!(codes, ["gs", "mail"]);
    assert!(
        s.update_phrase_lib_entry("工作", "mail", "a@b.com", "gs", "公司地址", 0, 1)
            .is_err(),
        "改成已有键"
    );

    s.remove_phrase_lib_entries("工作", &[k("gs", "公司地址"), k("nope", "x")])
        .unwrap();
    assert_eq!(s.phrase_lib_entries("工作").unwrap().len(), 1);
    assert_eq!(s.clear_phrase_lib("工作").unwrap(), 1);
    assert!(s.add_phrase_lib_entry("工作", "", "x", 0, 1).is_err());
    assert!(s.phrase_lib_entries("不存在").is_err());
}

/// 普通文本里的换行、制表符、反斜杠原样往返；命令栏文本（`$` 开头）的 `\n` 是字面序列，归命令栏管。
#[test]
fn entry_text_round_trips() {
    let s = store("escape");
    s.create_phrase_lib("文本").unwrap();
    let text = "第一行\n第二行\t尾 D:\\a.exe";
    s.add_phrase_lib_entry("文本", "ml", text, 0, 1800).unwrap();
    assert_eq!(s.phrase_lib_entries("文本").unwrap()[0].text, text);
    let cmd = "$CC(\"x\", proc.run(\"D:\\\\a.exe\"))";
    s.add_phrase_lib_entry("文本", "cc", cmd, 0, 1800).unwrap();
    let e = s.phrase_lib_entries("文本").unwrap();
    assert_eq!(e.iter().find(|x| x.code == "cc").unwrap().text, cmd);
}

#[test]
fn input_entries_and_rules_follow_switches() {
    let s = store("input");
    s.create_phrase_lib("工作").unwrap();
    s.create_phrase_lib("生活").unwrap();
    s.add_phrase_lib_entry("工作", "gs", "公司", 0, 1800)
        .unwrap();
    s.add_phrase_lib_entry("工作", "gt", "停用", 0, 1800)
        .unwrap();
    s.add_phrase_lib_entry("生活", "jz", "家", 0, 1800).unwrap();
    s.set_phrase_lib_entries_enabled("工作", &[k("gt", "停用")], false)
        .unwrap();
    s.set_phrase_lib_enabled("生活", false).unwrap();
    s.set_phrase_lib_scope("工作", vec!["wubi86".into()])
        .unwrap();

    let inp: Vec<_> = s
        .phrase_lib_input_entries()
        .into_iter()
        .map(|(n, e)| (n, e.code))
        .collect();
    assert_eq!(
        inp,
        [
            ("工作".to_string(), "gs".to_string()),
            ("生活".to_string(), "jz".to_string())
        ],
        "停用的条目不出，整库关了的由规则挡"
    );
    let rules = s.phrase_lib_rules();
    let r = |id: &str| rules.iter().find(|r| r.id == id).unwrap().clone();
    assert!(r("lib:工作").admits("pinyin") && !r("lib:工作").admits("wubi86"));
    assert!(!r("lib:生活").admits("pinyin"));
}

#[test]
fn hand_edited_file_is_picked_up_and_fingerprint_changes() {
    let s = store("hand");
    s.create_phrase_lib("手写").unwrap();
    let fp0 = fingerprint(s.user_text_dir());
    let p = s.user_text_dir().join("phrases/手写.phrases.dict.yaml");
    let mut body = std::fs::read_to_string(&p).unwrap();
    body.push_str("hx\t手写的\t1500\t0\t1\n");
    std::fs::write(&p, body).unwrap();
    assert_ne!(fingerprint(s.user_text_dir()), fp0);
    let e = s.phrase_lib_entries("手写").unwrap();
    assert_eq!(
        (e[0].code.as_str(), e[0].text.as_str(), e[0].weight),
        ("hx", "手写的", 1500)
    );
}

#[test]
fn groups_do_not_enumerate_libs() {
    let s = store("coexist");
    s.create_phrase_lib("工作").unwrap();
    assert!(s.phrase_groups().iter().all(|g| g.id != "工作"));
}
