use super::*;

fn store(tag: &str) -> Store {
    let p = std::env::temp_dir().join(format!("wind_pgrp_{tag}-{}.redb", std::process::id()));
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

/// 在 `<redb>.builtin/` 下写随包组文件并交给 store。
fn builtin(s: &Store, files: &[(&str, &str)]) {
    let d = s.user_text_dir().with_extension("builtin");
    std::fs::create_dir_all(&d).unwrap();
    let list = files
        .iter()
        .map(|(id, body)| {
            let path = d.join(format!("{id}.phrases.toml"));
            std::fs::write(&path, body).unwrap();
            BuiltinGroupFile {
                id: id.to_string(),
                path,
            }
        })
        .collect();
    s.set_builtin_phrase_groups(list);
}

fn get(s: &Store, id: &str) -> PhraseGroup {
    s.phrase_groups().into_iter().find(|g| g.id == id).unwrap()
}

fn ids(s: &Store) -> Vec<(String, GroupLayer)> {
    s.phrase_groups()
        .into_iter()
        .map(|g| (g.id, g.layer))
        .collect()
}

/// 枚举序：随包在前、用户层在后；同 id 用户层遮蔽随包（标 shadows_builtin）。
#[test]
fn builtin_first_then_user_and_user_shadows_same_id() {
    let s = store("order");
    builtin(&s, &[("b", SET), ("z", SET)]);
    let root = s.user_text_dir().to_path_buf();
    std::fs::create_dir_all(dir(&root)).unwrap();
    std::fs::write(source_path(&root, "a"), SET).unwrap();
    std::fs::write(source_path(&root, "z"), SET).unwrap();
    std::fs::write(dir(&root).join("note.txt"), "").unwrap();
    use GroupLayer::*;
    assert_eq!(
        ids(&s),
        [
            ("b".into(), Builtin),
            ("a".into(), User),
            ("z".into(), User)
        ]
    );
    assert!(get(&s, "z").shadows_builtin && !get(&s, "a").shadows_builtin);
    assert_eq!(get(&s, "a").file, "phrases/a.phrases.toml");
}

/// 生效值：登记有就用登记的，否则用文件头的；文件头也没有则开、不排除方案。
/// 用户层文件缺登记 ⇒ 未启用（手工放进来、同步来的先不生效）。
#[test]
fn header_defaults_registry_overrides_and_unregistered_user_is_off() {
    let s = store("defaults");
    builtin(
        &s,
        &[
            ("h", "enabled = false\noff_schemas = [\"wubi86\"]\n"),
            ("plain", ""),
        ],
    );
    let root = s.user_text_dir().to_path_buf();
    std::fs::create_dir_all(dir(&root)).unwrap();
    std::fs::write(source_path(&root, "u"), SET).unwrap();
    let h = get(&s, "h");
    assert!(!h.enabled && !h.default_enabled);
    assert_eq!(h.off_schemas, ["wubi86"]);
    let p = get(&s, "plain");
    assert!(p.enabled && p.off_schemas.is_empty());
    assert!(!get(&s, "u").enabled, "用户层缺登记 = 未启用");

    std::fs::write(
        index_path(&root),
        "[[group]]\nid = \"h\"\nenabled = true\n\n[[group]]\nid = \"plain\"\noff_schemas = [\"pinyin\"]\n\n[[group]]\nid = \"u\"\n",
    )
    .unwrap();
    let h = get(&s, "h");
    assert!(h.enabled);
    assert_eq!(h.off_schemas, ["wubi86"], "只写 enabled 时范围仍用文件头");
    assert_eq!(get(&s, "plain").off_schemas, ["pinyin"]);
    assert!(!get(&s, "u").enabled, "用户层登记没写 enabled 仍未启用");
}

/// 旧版单文件组没有 name 时显示「系统短语」。
#[test]
fn legacy_group_label() {
    let s = store("legacy");
    builtin(
        &s,
        &[("system", "[[phrases]]\ncode = \"a\"\ntext = \"甲\"\n")],
    );
    assert_eq!(get(&s, "system").label, "系统短语");
}

/// 解析失败的组标 broken、条目为空，不影响其它组。
#[test]
fn broken_file_is_flagged() {
    let s = store("broken");
    builtin(&s, &[("bad", "[[phrases]\n"), ("ok", SET)]);
    assert!(get(&s, "bad").broken && get(&s, "bad").entries.is_empty());
    assert_eq!(get(&s, "ok").entries.len(), 2);
}

/// 开关、范围、恢复默认：随包组删 enabled / off_schemas，删空了连登记项一起删；用户层组只恢复范围。
#[test]
fn switch_scope_and_reset() {
    let s = store("reset");
    builtin(&s, &[("b", SET)]);
    let root = s.user_text_dir().to_path_buf();
    s.set_phrase_group_enabled("b", false).unwrap();
    s.set_phrase_group_scope("b", vec!["wubi86".into()])
        .unwrap();
    let b = get(&s, "b");
    assert!(!b.enabled && b.off_schemas == ["wubi86"]);
    s.reset_phrase_group("b").unwrap();
    let b = get(&s, "b");
    assert!(b.enabled && b.off_schemas.is_empty());
    assert!(registrations(&root).is_empty());

    s.import_phrase_group("u", "", SET, Some(origin()), true)
        .unwrap();
    s.set_phrase_group_scope("u", vec!["x".into()]).unwrap();
    s.reset_phrase_group("u").unwrap();
    let u = get(&s, "u");
    assert!(u.enabled && u.off_schemas.is_empty() && u.origin.is_some());

    assert!(s.set_phrase_group_enabled("nope", true).is_err());
    assert!(s.set_phrase_group_scope("nope", vec![]).is_err());
    assert!(s.reset_phrase_group("nope").is_err());
}

#[test]
fn import_then_list_and_errors() {
    let s = store("import");
    let n = s
        .import_phrase_group("t", "", SET, Some(origin()), false)
        .unwrap();
    assert_eq!(n, 2);
    let i = get(&s, "t");
    assert_eq!(i.label, "常用");
    assert!(!i.enabled && i.entries.len() == 2 && i.layer == GroupLayer::User);
    assert_eq!(
        i.origin.as_ref().unwrap().sha256.len(),
        64,
        "sha256 按落盘正文算"
    );
    assert!(
        s.import_phrase_group("t", "", SET, None, true).is_err(),
        "同名"
    );
    assert!(s.import_phrase_group("../x", "", SET, None, true).is_err());
    assert!(
        s.import_phrase_group("p", "", "[[phrases]\n", None, true)
            .is_err()
    );
    assert!(
        s.import_phrase_group("p", "", "name = \"x\"\n", None, true)
            .is_err(),
        "0 条"
    );
    assert!(!source_path(s.user_text_dir(), "p").exists());
}

/// 与随包组同 id 的导入写到用户层、遮蔽随包；删掉即恢复随包。随包组不能删、不能在线覆盖。
#[test]
fn import_over_builtin_shadows_and_delete_restores() {
    let s = store("shadow");
    builtin(&s, &[("b", "[[phrases]]\ncode = \"x\"\ntext = \"随包\"\n")]);
    assert!(s.delete_phrase_group("b").is_err());
    assert!(s.replace_phrase_group("b", SET, None).is_err());
    s.import_phrase_group("b", "", SET, None, true).unwrap();
    let g = get(&s, "b");
    assert!(g.layer == GroupLayer::User && g.shadows_builtin && g.entries.len() == 2);
    s.delete_phrase_group("b").unwrap();
    let g = get(&s, "b");
    assert!(g.layer == GroupLayer::Builtin && g.entries[0].text == "随包");
}

#[test]
fn import_name_fills_only_when_content_has_none() {
    let s = store("name");
    let bare = "[[phrases]]\ncode = \"a\"\ntext = \"甲\"\n";
    s.import_phrase_group("x", "给定名", bare, None, true)
        .unwrap();
    s.import_phrase_group("y", "给定名", SET, None, true)
        .unwrap();
    s.import_phrase_group("z", "", bare, None, true).unwrap();
    let labels: Vec<_> = s.phrase_groups().into_iter().map(|i| i.label).collect();
    assert_eq!(labels, ["给定名", "常用", "z"]);
}

#[test]
fn modified_compares_origin_sha256() {
    let s = store("modified");
    s.import_phrase_group("a", "", SET, Some(origin()), true)
        .unwrap();
    assert!(!get(&s, "a").modified);
    let p = source_path(s.user_text_dir(), "a");
    let mut t = std::fs::read_to_string(&p).unwrap();
    t.push_str("\n[[phrases]]\ncode = \"c\"\ntext = \"丙\"\n");
    std::fs::write(&p, t).unwrap();
    let i = get(&s, "a");
    assert!(i.modified && i.entries.len() == 3);
    // 调用方给的 sha256 不作数
    s.replace_phrase_group(
        "a",
        SET,
        Some(Origin {
            sha256: "forged".into(),
            ..origin()
        }),
    )
    .unwrap();
    assert!(!get(&s, "a").modified);
}

#[test]
fn replace_keeps_switch_and_name_and_requires_existing() {
    let s = store("replace");
    assert!(s.replace_phrase_group("a", SET, None).is_err());
    s.import_phrase_group("a", "", SET, Some(origin()), true)
        .unwrap();
    let n = s
        .replace_phrase_group("a", "[[phrases]]\ncode = \"c\"\ntext = \"丙\"\n", None)
        .unwrap();
    assert_eq!(n, 1);
    let i = get(&s, "a");
    assert!(i.enabled && i.origin.is_none());
    assert_eq!(i.label, "常用", "新正文没有 name 沿用旧的");
    assert!(s.replace_phrase_group("a", "name = \"x\"\n", None).is_err());
}

#[test]
fn delete_removes_file_and_registration() {
    let s = store("delete");
    let root = s.user_text_dir().to_path_buf();
    s.import_phrase_group("a", "", SET, None, true).unwrap();
    s.delete_phrase_group("a").unwrap();
    assert!(!source_path(&root, "a").exists());
    assert!(registrations(&root).is_empty());
    assert!(s.delete_phrase_group("a").is_err());
}

#[test]
fn fingerprint_and_changed_follow_files() {
    let s = store("fp");
    let root = s.user_text_dir().to_path_buf();
    assert!(!s.phrase_groups_changed(), "没取过基线只记下");
    s.import_phrase_group("a", "", SET, None, true).unwrap();
    assert!(s.phrase_groups_changed());
    assert!(!s.phrase_groups_changed(), "报过一次后不重复");
    let f0 = fingerprint(&root);
    std::fs::write(source_path(&root, "a"), format!("{SET}\n# x\n")).unwrap();
    assert_ne!(fingerprint(&root), f0);
    s.load_phrase_groups();
    assert!(!s.phrase_groups_changed(), "加载过即更新基线");
}

/// 登记坏了：用户层组按未启用，随包组回到文件头默认。
#[test]
fn corrupt_index_falls_back_to_defaults() {
    let s = store("corrupt");
    builtin(&s, &[("b", SET)]);
    let root = s.user_text_dir().to_path_buf();
    s.import_phrase_group("a", "", SET, None, true).unwrap();
    s.set_phrase_group_enabled("b", false).unwrap();
    std::fs::write(index_path(&root), "[[group\n").unwrap();
    assert!(!get(&s, "a").enabled);
    assert!(get(&s, "b").enabled);
}

/// 用户层组只设过范围（没写开关）仍按未启用。
#[test]
fn scope_on_unregistered_user_group_keeps_it_off() {
    let s = store("scope_off");
    let root = s.user_text_dir().to_path_buf();
    std::fs::create_dir_all(dir(&root)).unwrap();
    std::fs::write(source_path(&root, "u"), SET).unwrap();
    s.set_phrase_group_scope("u", vec!["wubi86".into()])
        .unwrap();
    assert!(!get(&s, "u").enabled);
}

/// 删掉遮蔽随包组的用户版：随包组自己的开关与范围留着。
#[test]
fn deleting_shadow_keeps_builtin_registration() {
    let s = store("shadow_reg");
    builtin(&s, &[("b", "[[phrases]]\ncode = \"x\"\ntext = \"随包\"\n")]);
    s.set_phrase_group_enabled("b", false).unwrap();
    s.set_phrase_group_scope("b", vec!["wubi86".into()])
        .unwrap();
    s.import_phrase_group("b", "", SET, Some(origin()), true)
        .unwrap();
    s.delete_phrase_group("b").unwrap();
    let g = get(&s, "b");
    assert!(g.layer == GroupLayer::Builtin && g.origin.is_none());
    assert_eq!(g.off_schemas, ["wubi86"]);
}
