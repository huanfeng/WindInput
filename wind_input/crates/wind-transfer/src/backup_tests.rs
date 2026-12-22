use super::*;
use std::fs;

/// 空 sources/targets（只考察 store 数据域时用，文件域一概不带）。
fn empty_sources() -> BackupSources<'static> {
    BackupSources {
        user_config_file: None,
        compat_file: None,
        user_schemas_dir: None,
        user_schema_overrides_dir: None,
        user_themes_dir: None,
        state_file: None,
        user_dir: None,
        skip_dirs: &[],
    }
}

fn empty_targets() -> RestoreTargets<'static> {
    RestoreTargets {
        user_config_file: None,
        compat_file: None,
        user_schemas_dir: None,
        user_schema_overrides_dir: None,
        user_themes_dir: None,
        state_file: None,
        user_dir: None,
    }
}

fn open_store(dir: &std::path::Path, tag: &str) -> Store {
    Store::open(dir.join(format!("{tag}.redb"))).unwrap()
}

/// 补全学习数据（邮箱后缀 + 网址历史）必须随整机备份走一个来回。
///
/// 这两类是键不带方案的全局段，不在 `list_data_schemas()` 的逐 schema 循环里：漏登记
/// `create_backup` 时备份与还原都不报错，用户换机后才发现学的东西全没了。
#[test]
fn backup_roundtrip_carries_completion_learning_data() {
    use wind_store::completion::CompletionKind;
    let t = tempfile::tempdir().unwrap();
    let src = open_store(t.path(), "src");
    src.record_completion(CompletionKind::EmailSuffix, "mycorp.cn")
        .unwrap();
    src.record_completion(CompletionKind::EmailSuffix, "mycorp.cn")
        .unwrap();
    src.record_completion(CompletionKind::UrlHistory, "www.example.com")
        .unwrap();

    let pkg = t.path().join("b.zip");
    let r = create_backup(
        &src,
        &empty_sources(),
        &pkg,
        "0.0.0",
        "test",
        "2026-09-19T00:00:00Z",
        &BackupOptions {
            include_stats: false,
            include_state: false,
            sync: None,
        },
    )
    .unwrap();
    assert!(
        r.entries.iter().any(|e| e == "userdata/completions.jsonl"),
        "备份包里应有补全学习数据这一段，实际条目：{:?}",
        r.entries
    );

    let dst = open_store(t.path(), "dst");
    restore_backup(
        &pkg,
        &dst,
        &empty_targets(),
        crate::merge::Strategy::Replace,
        None,
    )
    .unwrap();
    assert_eq!(
        dst.get_completion(CompletionKind::EmailSuffix, "mycorp.cn")
            .unwrap()
            .expect("邮箱后缀应被还原")
            .count,
        2,
        "次数要一并还原，否则还原后排序全乱"
    );
    assert_eq!(
        dst.list_completions(CompletionKind::UrlHistory, "", 0, 0)
            .unwrap()
            .1,
        1,
        "网址历史也该被还原"
    );
}

/// `--sections completion` 能单独还原这一段。
///
/// 这条钉的是 `RESTORE_SECTIONS` 那张与 `create_backup` 无编译期约束的白名单：
/// 漏登记不会报错，只是 `--sections` 里写了也被静默丢弃。
#[test]
fn completion_is_selectable_as_its_own_restore_section() {
    use wind_store::completion::CompletionKind;
    let t = tempfile::tempdir().unwrap();
    let src = open_store(t.path(), "s2");
    src.record_completion(CompletionKind::UrlHistory, "www.a.com")
        .unwrap();
    let pkg = t.path().join("b2.zip");
    create_backup(
        &src,
        &empty_sources(),
        &pkg,
        "0.0.0",
        "test",
        "2026-09-19T00:00:00Z",
        &BackupOptions {
            include_stats: false,
            include_state: false,
            sync: None,
        },
    )
    .unwrap();

    let dst = open_store(t.path(), "d2");
    let sections = vec!["completion".to_string()];
    let r = restore_backup(
        &pkg,
        &dst,
        &empty_targets(),
        crate::merge::Strategy::Replace,
        Some(&sections),
    )
    .unwrap();
    assert!(
        r.restored.iter().any(|p| p == "userdata/completions.jsonl"),
        "只选 completion 这一段时它必须被还原，实际：{:?}",
        r.restored
    );
    assert_eq!(
        dst.list_completions(CompletionKind::UrlHistory, "", 0, 0)
            .unwrap()
            .1,
        1
    );
}

/// 造一份最小可用的 wdat 字节流（供下面两条「替换后不得复用旧 reader」用）。
fn wdat_bytes(code: &str, text: &str) -> Vec<u8> {
    let t = tempfile::tempdir().unwrap();
    let p = t.path().join("x.wdat");
    let mut d = wind_dict::codetable::CodetableDict::empty();
    d.merge_single(code.into(), text.into(), 1, 0);
    let mut w = wind_dict::datformat::WdatWriter::new();
    d.export_to_wdat(&mut w);
    w.write(&p).unwrap();
    fs::read(&p).unwrap()
}

/// 把 mtime 拨回替换前，并校验「大小 + mtime」确已逐字段相同。
///
/// 池的 `(大小, mtime)` 判据在正常时序下本就能认出替换，不把前提做成确定的，测的就只是
/// 那道判据，删掉通知照样绿（同 `wind_dict::reader_pool` 的同名夹具）。
fn force_same_stamp(path: &std::path::Path, before: &std::fs::Metadata) {
    fs::File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_times(
            fs::FileTimes::new()
                .set_accessed(before.accessed().unwrap())
                .set_modified(before.modified().unwrap()),
        )
        .unwrap();
    let after = fs::metadata(path).unwrap();
    assert_eq!(
        (before.len(), before.modified().unwrap()),
        (after.len(), after.modified().unwrap()),
        "前提没造出来：替换后大小或 mtime 仍有差别，本测试会退化成在测 stamp 判据"
    );
}

/// 方案导入覆盖 sidecar `.wdat` 后，运行中的引擎不得再拿到旧内容。
///
/// 包里可以只带 `.wdat`（见 `collect_packs_wdat_only_dict`），那种词库直接走 `reader_pool`
/// 打开，导入时运行中的引擎手里还攥着旧映射。
#[test]
fn importing_a_pooled_wdat_invalidates_the_reader() {
    let t = tempfile::tempdir().unwrap();
    let user = t.path().join("u");
    fs::create_dir_all(user.join("wb")).unwrap();
    let target = user.join("wb/main.wdat");
    fs::write(&target, wdat_bytes("aa", "旧")).unwrap();
    let before = fs::metadata(&target).unwrap();

    let held = wind_dict::reader_pool::open_wdat(&target).unwrap();
    assert_eq!(held.search("aa").len(), 1);

    crate::scheme::write_staged(
        &[("wb/main.wdat".to_string(), wdat_bytes("bb", "新"))],
        &user,
        crate::merge::Strategy::Replace,
    )
    .unwrap();
    force_same_stamp(&target, &before);

    let fresh = wind_dict::reader_pool::open_wdat(&target).unwrap();
    assert_eq!(fresh.search("bb").len(), 1, "导入后必须读到新词库");
    assert!(fresh.search("aa").is_empty(), "旧内容不该还在");
}

/// 备份还原覆盖 sidecar `.wdat` 后同理——还原的 `schema_file` 来自
/// `walk_dir(user_schemas_dir)`，同样囊括 `.wdat`。
///
/// 导入与还原是两个写盘口、各挂各的通知，合成一条就会漏一个还能过。
#[test]
fn restoring_a_pooled_wdat_invalidates_the_reader() {
    let t = tempfile::tempdir().unwrap();
    let target = t.path().join("wb/main.wdat");
    fs::create_dir_all(target.parent().unwrap()).unwrap();
    fs::write(&target, wdat_bytes("aa", "旧")).unwrap();
    let before = fs::metadata(&target).unwrap();

    let held = wind_dict::reader_pool::open_wdat(&target).unwrap();
    assert_eq!(held.search("aa").len(), 1);

    assert!(
        write_file(
            &target,
            &wdat_bytes("bb", "新"),
            crate::merge::Strategy::Replace
        )
        .unwrap()
    );
    force_same_stamp(&target, &before);

    let fresh = wind_dict::reader_pool::open_wdat(&target).unwrap();
    assert_eq!(fresh.search("bb").len(), 1, "还原后必须读到新词库");
    assert!(fresh.search("aa").is_empty(), "旧内容不该还在");
}

fn seed_store(dir: &std::path::Path) -> wind_store::store::Store {
    seed_store_as(dir, "t")
}

fn seed_store_as(dir: &std::path::Path, tag: &str) -> wind_store::store::Store {
    let s = open_store(dir, tag);
    s.add_user_word("wb", "a", "工", 100, 0).unwrap();
    s.learn_temp_word("wb", "ab", "临", 5, 0).unwrap();
    s.record_freq("wb", "a", "工").unwrap();
    s.pin_shadow("wb", "aa", "恭", None, 0).unwrap();
    s.add_phrase("bj", "北京", 0, 10).unwrap();
    // 常用字覆盖：全局段（键不带方案），两个方向各一条。
    s.set_common_char_override("槮", true).unwrap();
    s.set_common_char_override("的", false).unwrap();
    // 字符类用户层：全局段，value 是 yaml 文本。
    s.set_charset_doc("emoji", "key: emoji\ndefault: rare\n")
        .unwrap();
    s
}

#[test]
fn create_backup_covers_all_sections() {
    let t = tempfile::tempdir().unwrap();
    let s = seed_store(t.path());
    // 文件域 fixtures
    let cfg = t.path().join("config.toml");
    fs::write(&cfg, "[ui]\n").unwrap();
    let compat = t.path().join("compat.toml");
    fs::write(&compat, "[[apps]]\nprocess = \"Weixin.exe\"\n").unwrap();
    let schemas = t.path().join("schemas");
    fs::create_dir_all(schemas.join("my")).unwrap();
    fs::write(schemas.join("my.schema.toml"), "[schema]\nid=\"my\"\n").unwrap();
    fs::write(schemas.join("my/d.yaml"), "d").unwrap();
    let overrides = t.path().join("schema_overrides");
    fs::create_dir_all(&overrides).unwrap();
    fs::write(overrides.join("my.toml"), "auto_pair = false\n").unwrap();
    let themes = t.path().join("themes");
    fs::create_dir_all(themes.join("dark")).unwrap();
    fs::write(themes.join("dark/theme.toml"), "[meta]\nname=\"dark\"\n").unwrap();
    let state = t.path().join("state.toml");
    fs::write(&state, "[toolbar]\n").unwrap();

    let out = t.path().join("backup.zip");
    let src = BackupSources {
        user_config_file: Some(&cfg),
        compat_file: Some(&compat),
        user_schemas_dir: Some(&schemas),
        user_schema_overrides_dir: Some(&overrides),
        user_themes_dir: Some(&themes),
        state_file: Some(&state),
        user_dir: None,
        skip_dirs: &[],
    };
    let r = create_backup(
        &s,
        &src,
        &out,
        "1.0.0",
        "windows",
        "t",
        &BackupOptions {
            include_stats: true,
            include_state: true,
            sync: None,
        },
    )
    .unwrap();

    let m = crate::bundle::read_manifest(&out).unwrap();
    assert_eq!(m.kind, crate::bundle::BundleKind::Backup);
    let types: Vec<&str> = m.contents.iter().map(|e| e.r#type.as_str()).collect();
    for ty in [
        "config",
        "dict",
        "temp",
        "phrase",
        "freq",
        "shadow",
        "common_chars",
        "charset",
        "stats",
        "stats_meta",
        "schema_file",
        "schema_override_file",
        "theme_file",
        "state",
        "compat",
    ] {
        assert!(types.contains(&ty), "缺 {ty} 条目; got {types:?}");
    }
    // dict 条目路径与 meta.schema
    let dict = m.contents.iter().find(|e| e.r#type == "dict").unwrap();
    assert_eq!(dict.path, "userdata/user_words/wb.wdict");
    assert_eq!(dict.meta.get("schema").and_then(|v| v.as_str()), Some("wb"));
    // schema_file 递归含子目录文件
    assert!(m.contents.iter().any(|e| e.path == "schemas/my/d.yaml"));
    // schema_override_file 路径前缀正确
    assert!(
        m.contents
            .iter()
            .any(|e| e.path == "schema_overrides/my.toml")
    );
    // 载荷可取
    let bytes = crate::bundle::extract_entry(&out, "config/config.toml").unwrap();
    assert_eq!(bytes, b"[ui]\n");
    let compat_bytes = crate::bundle::extract_entry(&out, "config/compat.toml").unwrap();
    assert_eq!(compat_bytes, b"[[apps]]\nprocess = \"Weixin.exe\"\n");
    assert!(!r.entries.is_empty());
}

#[test]
fn restore_roundtrip_full() {
    let t = tempfile::tempdir().unwrap();
    let s = seed_store(t.path());
    let cfg = t.path().join("config.toml");
    std::fs::write(&cfg, "[ui]\n").unwrap();
    let compat = t.path().join("compat.toml");
    std::fs::write(&compat, "[[apps]]\nprocess = \"Weixin.exe\"\n").unwrap();
    let overrides = t.path().join("schema_overrides");
    std::fs::create_dir_all(&overrides).unwrap();
    std::fs::write(overrides.join("my.toml"), "auto_pair = false\n").unwrap();
    let out = t.path().join("b.zip");
    let src = BackupSources {
        user_config_file: Some(&cfg),
        compat_file: Some(&compat),
        user_schemas_dir: None,
        user_schema_overrides_dir: Some(&overrides),
        user_themes_dir: None,
        state_file: None,
        user_dir: None,
        skip_dirs: &[],
    };
    create_backup(
        &s,
        &src,
        &out,
        "1.0.0",
        "windows",
        "t",
        &BackupOptions {
            include_stats: true,
            include_state: false,
            sync: None,
        },
    )
    .unwrap();

    // 全新目标环境
    let t2 = tempfile::tempdir().unwrap();
    let s2 = wind_store::store::Store::open(t2.path().join("t2.redb")).unwrap();
    let cfg2 = t2.path().join("config.toml");
    let compat2 = t2.path().join("compat.toml");
    let overrides2 = t2.path().join("schema_overrides");
    let targets = RestoreTargets {
        user_config_file: Some(&cfg2),
        compat_file: Some(&compat2),
        user_schemas_dir: None,
        user_schema_overrides_dir: Some(&overrides2),
        user_themes_dir: None,
        state_file: None,
        user_dir: None,
    };
    let r = restore_backup(&out, &s2, &targets, crate::merge::Strategy::Merge, None).unwrap();
    assert!(r.conflicts.is_empty());
    assert!(r.schemas_touched.contains(&"wb".to_string()));
    assert_eq!(std::fs::read(&cfg2).unwrap(), b"[ui]\n");
    assert_eq!(
        std::fs::read(&compat2).unwrap(),
        b"[[apps]]\nprocess = \"Weixin.exe\"\n"
    );
    assert_eq!(
        std::fs::read(overrides2.join("my.toml")).unwrap(),
        b"auto_pair = false\n"
    );
    assert_eq!(s2.get_user_words("wb", "a").unwrap()[0].weight, 100);
    assert_eq!(s2.get_temp_word("wb", "ab", "临").unwrap(), Some(1));
    assert_eq!(s2.get_freq("wb", "a", "工").unwrap().unwrap().count, 1);
    assert_eq!(s2.list_shadow_rules("wb").unwrap().len(), 1);
    assert!(s2.list_phrases().unwrap().iter().any(|p| p.code == "bj"));
    // 常用字覆盖：两个方向都要还原（只还原一个方向的话，用户会发现「我降级过的字
    // 回来了、升级过的还在」这种半吊子状态）。
    assert_eq!(s2.get_common_char_override("槮").unwrap(), Some(true));
    assert_eq!(s2.get_common_char_override("的").unwrap(), Some(false));
}

#[test]
fn restore_sections_filter_and_merge_conflict() {
    let t = tempfile::tempdir().unwrap();
    let s = seed_store(t.path());
    let cfg = t.path().join("config.toml");
    std::fs::write(&cfg, "[ui]\n").unwrap();
    let out = t.path().join("b.zip");
    let src = BackupSources {
        user_config_file: Some(&cfg),
        compat_file: None,
        user_schemas_dir: None,
        user_schema_overrides_dir: None,
        user_themes_dir: None,
        state_file: None,
        user_dir: None,
        skip_dirs: &[],
    };
    create_backup(
        &s,
        &src,
        &out,
        "1.0.0",
        "windows",
        "t",
        &BackupOptions {
            include_stats: false,
            include_state: false,
            sync: None,
        },
    )
    .unwrap();

    let t2 = tempfile::tempdir().unwrap();
    let s2 = wind_store::store::Store::open(t2.path().join("t2.redb")).unwrap();
    let cfg2 = t2.path().join("config.toml");
    std::fs::write(&cfg2, "LOCAL").unwrap();
    let targets = RestoreTargets {
        user_config_file: Some(&cfg2),
        compat_file: None,
        user_schemas_dir: None,
        user_schema_overrides_dir: None,
        user_themes_dir: None,
        state_file: None,
        user_dir: None,
    };
    // 只还原 config；Merge 下本地已存在 → conflict，内容不变
    let sections = vec!["config".to_string()];
    let r = restore_backup(
        &out,
        &s2,
        &targets,
        crate::merge::Strategy::Merge,
        Some(&sections),
    )
    .unwrap();
    assert_eq!(r.conflicts, vec!["config/config.toml"]);
    assert_eq!(std::fs::read(&cfg2).unwrap(), b"LOCAL");
    assert!(
        s2.get_user_words("wb", "a").unwrap().is_empty(),
        "dict 未在 sections，不还原"
    );
    // Replace 覆盖
    let r2 = restore_backup(
        &out,
        &s2,
        &targets,
        crate::merge::Strategy::Replace,
        Some(&sections),
    )
    .unwrap();
    assert!(r2.conflicts.is_empty());
    assert_eq!(std::fs::read(&cfg2).unwrap(), b"[ui]\n");
}

/// 联想历史（t185 方案 B）随「freq」段备份 / 还原：选了 `freq` 段就带上它。
#[test]
fn assoc_history_roundtrips_under_freq_section() {
    let t = tempfile::tempdir().unwrap();
    let s = seed_store(t.path());
    s.record_assoc_pick("wb", "荷", "荷枪实弹").unwrap();
    s.record_assoc_pick("wb", "荷", "荷枪实弹").unwrap();
    let out = t.path().join("b.zip");
    let src = BackupSources {
        user_config_file: None,
        compat_file: None,
        user_schemas_dir: None,
        user_schema_overrides_dir: None,
        user_themes_dir: None,
        state_file: None,
        user_dir: None,
        skip_dirs: &[],
    };
    let opts = BackupOptions {
        include_stats: false,
        include_state: false,
        sync: None,
    };
    create_backup(&s, &src, &out, "1.0.0", "windows", "t", &opts).unwrap();

    let t2 = tempfile::tempdir().unwrap();
    let s2 = wind_store::store::Store::open(t2.path().join("t2.redb")).unwrap();
    s2.record_assoc_pick("wb", "荷", "荷花").unwrap(); // 本地旧记录
    let targets = RestoreTargets {
        user_config_file: None,
        compat_file: None,
        user_schemas_dir: None,
        user_schema_overrides_dir: None,
        user_themes_dir: None,
        state_file: None,
        user_dir: None,
    };
    let sections = vec!["freq".to_string()];
    restore_backup(
        &out,
        &s2,
        &targets,
        crate::merge::Strategy::Replace,
        Some(&sections),
    )
    .unwrap();
    let got = s2.assoc_history("wb", "荷", 0).unwrap();
    assert_eq!(got.len(), 1, "Replace 清掉本地旧记录：{got:?}");
    assert_eq!((got[0].0.as_str(), got[0].1.count), ("荷枪实弹", 2));
}

/// 备份里**没有**联想历史条目（源库无历史 / 旧备份）时，Replace 还原 freq 段也清空本地历史。
#[test]
fn freq_replace_clears_assoc_history_even_without_entry() {
    let t = tempfile::tempdir().unwrap();
    let s = seed_store(t.path());
    let out = t.path().join("b.zip");
    let src = BackupSources {
        user_config_file: None,
        compat_file: None,
        user_schemas_dir: None,
        user_schema_overrides_dir: None,
        user_themes_dir: None,
        state_file: None,
        user_dir: None,
        skip_dirs: &[],
    };
    let opts = BackupOptions {
        include_stats: false,
        include_state: false,
        sync: None,
    };
    create_backup(&s, &src, &out, "1.0.0", "windows", "t", &opts).unwrap();

    let t2 = tempfile::tempdir().unwrap();
    let s2 = wind_store::store::Store::open(t2.path().join("t2.redb")).unwrap();
    s2.record_assoc_pick("wb", "荷", "荷花").unwrap(); // 本地旧记录
    let targets = RestoreTargets {
        user_config_file: None,
        compat_file: None,
        user_schemas_dir: None,
        user_schema_overrides_dir: None,
        user_themes_dir: None,
        state_file: None,
        user_dir: None,
    };
    let sections = vec!["freq".to_string()];
    restore_backup(
        &out,
        &s2,
        &targets,
        crate::merge::Strategy::Replace,
        Some(&sections),
    )
    .unwrap();
    assert_eq!(s2.get_freq("wb", "a", "工").unwrap().unwrap().count, 1);
    let got = s2.assoc_history("wb", "荷", 0).unwrap();
    assert!(got.is_empty(), "Replace freq 段应清掉本地联想历史：{got:?}");
}

#[test]
fn restore_replace_clears_data_domain() {
    let t = tempfile::tempdir().unwrap();
    let s = seed_store(t.path());
    let out = t.path().join("b.zip");
    let src = BackupSources {
        user_config_file: None,
        compat_file: None,
        user_schemas_dir: None,
        user_schema_overrides_dir: None,
        user_themes_dir: None,
        state_file: None,
        user_dir: None,
        skip_dirs: &[],
    };
    create_backup(
        &s,
        &src,
        &out,
        "1.0.0",
        "windows",
        "t",
        &BackupOptions {
            include_stats: false,
            include_state: false,
            sync: None,
        },
    )
    .unwrap();

    let t2 = tempfile::tempdir().unwrap();
    let s2 = wind_store::store::Store::open(t2.path().join("t2.redb")).unwrap();
    s2.add_user_word("wb", "zz", "杂", 1, 0).unwrap(); // 本地杂词
    let targets = RestoreTargets {
        user_config_file: None,
        compat_file: None,
        user_schemas_dir: None,
        user_schema_overrides_dir: None,
        user_themes_dir: None,
        state_file: None,
        user_dir: None,
    };
    let sections = vec!["dict".to_string()];
    restore_backup(
        &out,
        &s2,
        &targets,
        crate::merge::Strategy::Replace,
        Some(&sections),
    )
    .unwrap();
    let all = s2.search_user_words_prefix("wb", "", 0).unwrap();
    assert_eq!(all.len(), 1, "Replace 清掉杂词只剩备份内容");
    assert_eq!(all[0].code, "a");
}

#[test]
fn create_backup_options_exclude() {
    let t = tempfile::tempdir().unwrap();
    let s = seed_store(t.path());
    let out = t.path().join("b2.zip");
    let src = BackupSources {
        user_config_file: None,
        compat_file: None,
        user_schemas_dir: None,
        user_schema_overrides_dir: None,
        user_themes_dir: None,
        state_file: None,
        user_dir: None,
        skip_dirs: &[],
    };
    create_backup(
        &s,
        &src,
        &out,
        "1.0.0",
        "windows",
        "t",
        &BackupOptions {
            include_stats: false,
            include_state: false,
            sync: None,
        },
    )
    .unwrap();
    let m = crate::bundle::read_manifest(&out).unwrap();
    let types: Vec<&str> = m.contents.iter().map(|e| e.r#type.as_str()).collect();
    assert!(!types.contains(&"stats"), "include_stats=false 不含 stats");
    assert!(!types.contains(&"state"));
    assert!(!types.contains(&"config"), "无 config 源则无 config 条目");
    assert!(!types.contains(&"compat"), "无 compat 源则无 compat 条目");
    assert!(types.contains(&"dict"), "store 数据域始终导出");
}

#[test]
fn section_of_maps_compat_and_schema_override_under_existing_sections() {
    // compat/schema_override_file 不是独立的还原范围勾选项，而是并入既有的
    // 「配置」「用户方案」段——否则设置页勾了「配置」却漏还原 compat.toml。
    assert_eq!(section_of("compat", "config/compat.toml"), "config");
    assert_eq!(
        section_of("schema_override_file", "schema_overrides/a.toml"),
        "schemas"
    );
}

/// 字符类的用户层进备份包、还原回库：换机器之后用户调过的类不能静默丢失。
///
/// 它在库里而不是目录里，故走 store 的 list / set 而不是 `user_*_dir`。文本原样进出。
#[test]
fn quick_format_is_backed_up_and_restored() {
    let t = tempfile::tempdir().unwrap();
    let out = t.path().join("q.zip");
    let store = open_store(t.path(), "q1");
    store.add_quick_format("date", "my", "yyyy").unwrap();
    let r = create_backup(
        &store,
        &empty_sources(),
        &out,
        "0",
        "test",
        "2026-10-15T00:00:00Z",
        &BackupOptions {
            include_stats: false,
            include_state: false,
            sync: None,
        },
    )
    .unwrap();
    assert!(
        r.entries.iter().any(|e| e == "userdata/quick_format.yaml"),
        "{:?}",
        r.entries
    );
    let store2 = open_store(t.path(), "q2");
    restore_backup(
        &out,
        &store2,
        &empty_targets(),
        crate::merge::Strategy::Replace,
        Some(&["quick_format".to_string()]),
    )
    .unwrap();
    assert_eq!(
        store2.get_quick_format("date").unwrap().unwrap().added[0].id,
        "my"
    );
}

#[test]
fn charsets_are_backed_up_and_restored() {
    let t = tempfile::tempdir().unwrap();
    let out = t.path().join("b.zip");
    let store = Store::open(t.path().join("s.redb")).unwrap();
    let text =
        "# 头注释\n---\nkey: 我的符号\nname: 我的符号\nranges: [U+2600-U+26FF]\n...\n★\n-☯\n";
    store.set_charset_doc("我的符号", text).unwrap();
    store
        .set_charset_doc("emoji", "key: emoji\ndefault: rare\n")
        .unwrap();
    let src = BackupSources {
        user_config_file: None,
        compat_file: None,
        user_schemas_dir: None,
        user_schema_overrides_dir: None,
        user_themes_dir: None,
        state_file: None,
        user_dir: None,
        skip_dirs: &[],
    };
    let r = create_backup(
        &store,
        &src,
        &out,
        "0",
        "test",
        "2026-09-05T00:00:00Z",
        &BackupOptions {
            include_stats: false,
            include_state: false,
            sync: None,
        },
    )
    .unwrap();
    assert!(
        r.entries.iter().any(|e| e == "charsets/我的符号.yaml"),
        "字符类没进备份包：{:?}",
        r.entries
    );

    let store2 = Store::open(t.path().join("s2.redb")).unwrap();
    // 目标库里先放一条「本机的」调整：Replace 模式该把它清掉。
    store2
        .set_charset_doc("local_only", "key: local_only\n")
        .unwrap();
    let targets = RestoreTargets {
        user_config_file: None,
        compat_file: None,
        user_schemas_dir: None,
        user_schema_overrides_dir: None,
        user_themes_dir: None,
        state_file: None,
        user_dir: None,
    };
    restore_backup(
        &out,
        &store2,
        &targets,
        crate::merge::Strategy::Replace,
        None,
    )
    .unwrap();
    assert_eq!(
        store2.get_charset_doc("我的符号").unwrap().as_deref(),
        Some(text),
        "文本必须原样还原"
    );
    assert!(store2.get_charset_doc("emoji").unwrap().is_some());
    assert_eq!(
        store2.get_charset_doc("local_only").unwrap(),
        None,
        "Replace 模式先清空再还原"
    );
}

/// 用户分库与开关文件原样进包（归 dict 段），还原写回 `data/` 下同一位置。
#[test]
fn user_dict_libs_roundtrip_as_files() {
    let t = tempfile::tempdir().unwrap();
    let s = open_store(t.path(), "src");
    s.create_user_dict("pinyin", "成语").unwrap();
    s.set_user_dict_enabled("pinyin", "shuangpin", "成语", false)
        .unwrap();
    let root = s.user_text_dir().to_path_buf();
    let lib = root.join("pinyin/dicts/成语.dict.yaml");
    let lib_bytes = fs::read(&lib).unwrap();
    let meta_bytes = fs::read(root.join("pinyin/dicts.toml")).unwrap();
    // `.backup/` 里的上一版 / 坏文件留存不进包
    fs::create_dir_all(root.join(".backup/dicts")).unwrap();
    fs::write(root.join(".backup/dicts.toml"), "x").unwrap();
    fs::write(root.join(".backup/dicts/坏.dict.yaml"), "---\n...\n").unwrap();
    let pkg = t.path().join("b.zip");
    create_backup(
        &s,
        &empty_sources(),
        &pkg,
        "0",
        "test",
        "t",
        &BackupOptions {
            include_stats: false,
            include_state: false,
            sync: None,
        },
    )
    .unwrap();
    let m = crate::bundle::read_manifest(&pkg).unwrap();
    let entry = |p: &str| m.contents.iter().find(|e| e.path == p).cloned();
    let e = entry("data/pinyin/dicts/成语.dict.yaml").expect("分库进包");
    assert_eq!(e.r#type, RAW_FILE);
    assert_eq!(entry("data/pinyin/dicts.toml").unwrap().r#type, RAW_FILE);
    assert!(
        m.contents.iter().all(|e| !e.path.contains(".backup")),
        "{:?}",
        m.contents.iter().map(|e| &e.path).collect::<Vec<_>>()
    );
    assert_eq!(section_of(&e.r#type, &e.path), "dict");

    // 只还原 temp 段：分库不动
    let t2 = tempfile::tempdir().unwrap();
    let s2 = open_store(t2.path(), "dst");
    let root2 = s2.user_text_dir().to_path_buf();
    let only_temp = vec!["temp".to_string()];
    restore_backup(
        &pkg,
        &s2,
        &empty_targets(),
        crate::merge::Strategy::Merge,
        Some(&only_temp),
    )
    .unwrap();
    assert!(!root2.join("pinyin/dicts/成语.dict.yaml").exists());

    let r = restore_backup(
        &pkg,
        &s2,
        &empty_targets(),
        crate::merge::Strategy::Merge,
        None,
    )
    .unwrap();
    assert_eq!(
        fs::read(root2.join("pinyin/dicts/成语.dict.yaml")).unwrap(),
        lib_bytes
    );
    assert_eq!(
        fs::read(root2.join("pinyin/dicts.toml")).unwrap(),
        meta_bytes
    );
    assert!(
        r.restored
            .contains(&"data/pinyin/dicts/成语.dict.yaml".to_string())
    );

    // 合并：已有同名文件算冲突、不覆盖；替换：覆盖
    fs::write(root2.join("pinyin/dicts/成语.dict.yaml"), "mine").unwrap();
    let r = restore_backup(
        &pkg,
        &s2,
        &empty_targets(),
        crate::merge::Strategy::Merge,
        None,
    )
    .unwrap();
    assert!(
        r.conflicts
            .contains(&"data/pinyin/dicts/成语.dict.yaml".to_string())
    );
    assert_eq!(
        fs::read(root2.join("pinyin/dicts/成语.dict.yaml")).unwrap(),
        b"mine"
    );
    restore_backup(
        &pkg,
        &s2,
        &empty_targets(),
        crate::merge::Strategy::Replace,
        None,
    )
    .unwrap();
    assert_eq!(
        fs::read(root2.join("pinyin/dicts/成语.dict.yaml")).unwrap(),
        lib_bytes
    );
}

/// 还原遇到正在外部编辑的文件：记为冲突跳过、不整写（编辑器还开着），其余照常还原。
#[test]
fn restore_skips_files_under_external_edit() {
    let t = tempfile::tempdir().unwrap();
    let s = seed_store(t.path());
    s.create_user_dict("pinyin", "成语").unwrap();
    s.set_user_dict_enabled("pinyin", "pinyin", "成语", false)
        .unwrap();
    let pkg = t.path().join("b.zip");
    create_backup(
        &s,
        &empty_sources(),
        &pkg,
        "0",
        "test",
        "t",
        &BackupOptions {
            include_stats: false,
            include_state: false,
            sync: None,
        },
    )
    .unwrap();
    let m = crate::bundle::read_manifest(&pkg).unwrap();
    let charset_entry = m
        .contents
        .iter()
        .find(|e| e.r#type == "charset")
        .unwrap()
        .path
        .clone();

    let t2 = tempfile::tempdir().unwrap();
    let s2 = open_store(t2.path(), "dst");
    s2.add_user_word("wb", "zz", "杂", 1, 0).unwrap();
    s2.create_user_dict("pinyin", "成语").unwrap();
    s2.set_charset_doc("emoji", "key: emoji\ndefault: common\n")
        .unwrap();
    for f in [
        "wb/user.dict.yaml",
        "wb/shadow.dict.yaml",
        "phrases.dict.yaml",
        "common_chars.yaml",
        "charsets/emoji.yaml",
        "pinyin/dicts/成语.dict.yaml",
        "pinyin/dicts.toml",
    ] {
        s2.begin_edit(f).unwrap();
    }
    let words_file = s2.user_text_path("wb");
    let words_before = fs::read(&words_file).unwrap();
    let r = restore_backup(
        &pkg,
        &s2,
        &empty_targets(),
        crate::merge::Strategy::Replace,
        None,
    )
    .unwrap();
    for p in [
        "userdata/user_words/wb.wdict",
        "userdata/shadow/wb.jsonl",
        "userdata/phrases.wdict",
        "userdata/common_chars.jsonl",
        charset_entry.as_str(),
        "data/pinyin/dicts/成语.dict.yaml",
        "data/pinyin/dicts.toml",
    ] {
        assert!(r.conflicts.iter().any(|c| c == p), "{p}: {:?}", r.conflicts);
    }
    assert_eq!(
        fs::read(&words_file).unwrap(),
        words_before,
        "编辑中的文件不整写"
    );
    assert!(
        r.restored
            .iter()
            .any(|p| p == "userdata/temp_words/wb.wdict"),
        "其余照常还原：{:?}",
        r.restored
    );
}

fn plain_opts() -> BackupOptions<'static> {
    BackupOptions {
        include_stats: false,
        include_state: false,
        sync: None,
    }
}

fn put(root: &std::path::Path, rel: &str, body: &str) {
    let p = root.join(rel);
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(p, body).unwrap();
}

/// 按给定条目拼一个备份包。
fn pack(path: &std::path::Path, entries: &[(&str, &str, &str)]) {
    let m = Manifest::new(BundleKind::Backup, "0", "test", "t");
    let mut w = BundleWriter::new(path, m).unwrap();
    for (name, ty, body) in entries {
        w.add_bytes_with(name, body.as_bytes(), ty, serde_json::Value::Null)
            .unwrap();
    }
    w.finish().unwrap();
}

/// 用户目录里除本机项外的文件都进包，还原到空目录后逐字节一致。
#[test]
fn raw_files_cover_user_dir_and_roundtrip() {
    let t = tempfile::tempdir().unwrap();
    let user = t.path().join("user");
    let data = [
        "phrases/工作.phrases.dict.yaml",
        "phrases/libs.toml",
        "phrases/market.phrases.toml",
        "phrases/index.toml",
        "universal/人名.dict.yaml",
        "universal/index.toml",
        "pinyin_misread.yaml",
    ];
    let files = [
        "system.softkeyboard.toml",
        "wind_setting.toml",
        "emoji/我的.txt",
        "我的注释.txt",
        "extensions/k/extension.toml",
        "mobile/skins/a/skin.toml",
    ];
    let excluded = [
        "meta.toml",
        "state.toml",
        "config.toml.bak-1",
        "screenshots/a.png",
        "logs/service.log",
        "app/wind_input.exe",
        ".hidden/a",
        "windinput-backup-1.zip",
    ];
    let s = open_store(&user, "userdata");
    let root = s.user_text_dir().to_path_buf();
    for f in data {
        put(&root, f, &format!("# {f}\n"));
    }
    put(&root, "phrases.sys_hash", "x");
    for f in files.iter().chain(&excluded) {
        put(&user, f, &format!("# {f}\n"));
    }
    put(&user, "config.toml", "a = 1\n");
    let skip = [user.join("app")];
    let src = BackupSources {
        user_dir: Some(&user),
        skip_dirs: &skip,
        ..empty_sources()
    };
    // 包就放在用户目录里：不能把自己也收进去
    let pkg = user.join("out.pkg");
    create_backup(&s, &src, &pkg, "0", "test", "t", &plain_opts()).unwrap();
    let m = crate::bundle::read_manifest(&pkg).unwrap();
    let mut raw: Vec<&str> = m
        .contents
        .iter()
        .filter(|e| e.r#type == RAW_FILE)
        .map(|e| e.path.as_str())
        .collect();
    raw.sort();
    let mut want: Vec<String> = data
        .iter()
        .map(|f| format!("data/{f}"))
        .chain(files.iter().map(|f| format!("user/{f}")))
        .collect();
    want.sort();
    assert_eq!(raw, want);
    for (sec, n) in section_counts(&m) {
        assert!(SECTIONS.contains(&sec.as_str()), "{sec} 没列进 SECTIONS");
        assert!(n > 0);
    }

    let user2 = t.path().join("user2");
    let s2 = open_store(&user2, "userdata");
    let targets = RestoreTargets {
        user_dir: Some(&user2),
        ..empty_targets()
    };
    let r = restore_backup(&pkg, &s2, &targets, crate::merge::Strategy::Merge, None).unwrap();
    assert!(r.conflicts.is_empty(), "{:?}", r.conflicts);
    for f in data {
        assert_eq!(
            fs::read_to_string(s2.user_text_dir().join(f)).unwrap(),
            format!("# {f}\n")
        );
    }
    for f in files {
        assert_eq!(
            fs::read_to_string(user2.join(f)).unwrap(),
            format!("# {f}\n")
        );
    }
}

/// 只勾「短语」段：短语分库与短语组还原，别的原样文件不动。
#[test]
fn raw_files_follow_their_own_section() {
    let t = tempfile::tempdir().unwrap();
    let pkg = t.path().join("b.zip");
    pack(
        &pkg,
        &[
            ("data/phrases/工作.phrases.dict.yaml", RAW_FILE, "a"),
            ("data/universal/人名.dict.yaml", RAW_FILE, "b"),
            ("user/extensions/k/extension.toml", RAW_FILE, "c"),
            ("user/wind_setting.toml", RAW_FILE, "d"),
        ],
    );
    let s = open_store(t.path(), "dst");
    let targets = RestoreTargets {
        user_dir: Some(t.path()),
        ..empty_targets()
    };
    let only = |sec: &str| {
        restore_backup(
            &pkg,
            &s,
            &targets,
            crate::merge::Strategy::Replace,
            Some(&[sec.to_string()]),
        )
        .unwrap()
        .restored
    };
    assert_eq!(only("phrase"), ["data/phrases/工作.phrases.dict.yaml"]);
    assert_eq!(only("dict"), ["data/universal/人名.dict.yaml"]);
    assert_eq!(only("extensions"), ["user/extensions/k/extension.toml"]);
    assert_eq!(only("config"), ["user/wind_setting.toml"]);
}

/// 合并还原：已有登记时，新还原的分库把自己的开关带过来，本机已有的不动。
#[test]
fn merge_restore_keeps_switches_of_new_phrase_libs() {
    let t = tempfile::tempdir().unwrap();
    let pkg = t.path().join("b.zip");
    pack(
        &pkg,
        &[
            // 登记排在源文件之前也要处理对
            (
                "data/phrases/libs.toml",
                RAW_FILE,
                "[[lib]]\nid = \"甲\"\nenabled = false\n[[lib]]\nid = \"乙\"\nenabled = false\n",
            ),
            ("data/phrases/甲.phrases.dict.yaml", RAW_FILE, "包里的"),
            ("data/phrases/乙.phrases.dict.yaml", RAW_FILE, "包里的"),
        ],
    );
    let s = open_store(t.path(), "dst");
    let root = s.user_text_dir().to_path_buf();
    put(&root, "phrases/甲.phrases.dict.yaml", "本机的");
    put(&root, "phrases/libs.toml", "[[lib]]\nid = \"丙\"\n");
    let r = restore_backup(
        &pkg,
        &s,
        &empty_targets(),
        crate::merge::Strategy::Merge,
        None,
    )
    .unwrap();
    assert_eq!(r.conflicts, ["data/phrases/甲.phrases.dict.yaml"]);
    let reg = fs::read_to_string(root.join("phrases/libs.toml")).unwrap();
    assert!(reg.contains("丙") && reg.contains("乙"), "{reg}");
    assert!(!reg.contains("甲"), "没还原的分库不带登记：{reg}");
}

/// 原样条目只能落在创建时会收的位置：不能借它改写配置、数据版本号或跳出目录。
#[test]
fn raw_entries_outside_their_places_are_rejected() {
    let t = tempfile::tempdir().unwrap();
    let pkg = t.path().join("b.zip");
    let bad = [
        "user/meta.toml",
        "user/config.toml",
        "user/data/phrases.dict.yaml",
        "user/../evil.txt",
        "user/.hidden",
        "data/phrases.dict.yaml",
        "data/../evil.txt",
        "data/.x/dicts.toml",
        "elsewhere/a.txt",
    ];
    let entries: Vec<_> = bad.iter().map(|p| (*p, RAW_FILE, "x")).collect();
    pack(&pkg, &entries);
    let user = t.path().join("user");
    let s = open_store(&user, "userdata");
    let targets = RestoreTargets {
        user_dir: Some(&user),
        ..empty_targets()
    };
    let r = restore_backup(&pkg, &s, &targets, crate::merge::Strategy::Replace, None).unwrap();
    assert!(r.restored.is_empty(), "{:?}", r.restored);
    assert_eq!(r.conflicts.len(), bad.len());
    assert!(!t.path().join("evil.txt").exists());
}

/// 0.127 起的旧包：用户分库用 `user_dict_file` / `user_dicts_meta` 两种条目。
#[test]
fn old_user_dict_entries_still_restore() {
    let t = tempfile::tempdir().unwrap();
    let pkg = t.path().join("b.zip");
    pack(
        &pkg,
        &[
            ("data/pinyin/dicts/成语.dict.yaml", "user_dict_file", "a"),
            ("data/pinyin/dicts.toml", "user_dicts_meta", "b"),
        ],
    );
    let s = open_store(t.path(), "dst");
    let r = restore_backup(
        &pkg,
        &s,
        &empty_targets(),
        crate::merge::Strategy::Merge,
        Some(&["dict".to_string()]),
    )
    .unwrap();
    assert_eq!(r.restored.len(), 2, "{:?}", r.conflicts);
    assert!(
        s.user_text_dir()
            .join("pinyin/dicts/成语.dict.yaml")
            .is_file()
    );
}

/// 各类数据都有一份的用户目录，返回（store、用户目录）。
fn full_user(dir: &std::path::Path) -> (Store, PathBuf) {
    let user = dir.join("user");
    fs::create_dir_all(&user).unwrap();
    // 用正式的库名：旁边的引擎状态目录按名字识别为本机项
    let s = seed_store_as(&user, "userdata");
    s.set_system_phrases(&[wind_store::phrases::SystemPhrase {
        code: "sj".into(),
        text: "时间".into(),
        enabled: true,
        ..Default::default()
    }])
    .unwrap();
    s.set_phrase_enabled("sj", "时间", false).unwrap();
    s.import_quick_format_yaml("kinds:\n  date:\n    disabled: [a]\n", true)
        .unwrap();
    s.put_daily_stat(
        "2026-01-02",
        &wind_store::stats::DailyStats {
            chinese: 5,
            ..Default::default()
        },
    )
    .unwrap();
    let root = s.user_text_dir().to_path_buf();
    put(&root, "phrases/工作.phrases.dict.yaml", "# lib\n");
    put(&root, "phrases/libs.toml", "# reg\n");
    for f in [
        "config.toml",
        "compat.toml",
        "schemas/my.schema.toml",
        "schemas/my/d.yaml",
        "schema_overrides/my.toml",
        "themes/dark/theme.toml",
        "extensions/k/extension.toml",
        "wind_setting.toml",
        "state/state.toml",
    ] {
        put(&user, f, &format!("# {f}\n"));
    }
    (s, user)
}

fn full_backup(s: &Store, user: &std::path::Path, out: &std::path::Path) -> Manifest {
    let at = |n: &str| user.join(n);
    create_backup(
        s,
        &BackupSources {
            user_config_file: Some(&at("config.toml")),
            compat_file: Some(&at("compat.toml")),
            user_schemas_dir: Some(&at("schemas")),
            user_schema_overrides_dir: Some(&at("schema_overrides")),
            user_themes_dir: Some(&at("themes")),
            state_file: Some(&at("state/state.toml")),
            user_dir: Some(user),
            skip_dirs: &[],
        },
        out,
        "0",
        "test",
        "t",
        &BackupOptions {
            include_stats: true,
            include_state: true,
            sync: None,
        },
    )
    .unwrap();
    crate::bundle::verify_bundle(out).unwrap()
}

fn with_targets<T>(user: &std::path::Path, f: impl FnOnce(&RestoreTargets) -> T) -> T {
    let at = |n: &str| user.join(n);
    f(&RestoreTargets {
        user_config_file: Some(&at("config.toml")),
        compat_file: Some(&at("compat.toml")),
        user_schemas_dir: Some(&at("schemas")),
        user_schema_overrides_dir: Some(&at("schema_overrides")),
        user_themes_dir: Some(&at("themes")),
        state_file: Some(&at("state/state.toml")),
        user_dir: Some(user),
    })
}

/// 包内全部条目的内容。
fn contents(pkg: &std::path::Path) -> std::collections::BTreeMap<String, String> {
    let m = crate::bundle::read_manifest(pkg).unwrap();
    let mut r = crate::bundle::BundleReader::open(pkg).unwrap();
    m.contents
        .iter()
        .map(|e| {
            let b = r.entry(&e.path).unwrap();
            (e.path.clone(), String::from_utf8(b).unwrap())
        })
        .collect()
}

/// 重置全部后什么用户内容都不剩；用那份备份还原，再备份出来逐条目一致。
#[test]
fn reset_removes_everything_backed_up_and_restores_back() {
    let t = tempfile::tempdir().unwrap();
    let (s, user) = full_user(t.path());
    // 备份里没有的（只属于本机）不动
    put(&user, "logs/a.log", "x");
    let pkg = t.path().join("a.zip");
    let m = full_backup(&s, &user, &pkg);
    let before = contents(&pkg);
    let covered: std::collections::BTreeSet<&str> = m
        .contents
        .iter()
        .map(|e| section_of(&e.r#type, &e.path))
        .collect();
    assert_eq!(
        covered,
        SECTIONS.iter().copied().collect(),
        "夹具须覆盖每一段，否则漏清了也看不出来"
    );

    // 备份之后才出现的文件不在包里，不能删
    put(&user, "themes/new/theme.toml", "n");
    let r = with_targets(&user, |x| reset_to_defaults(&m, &s, x, None));
    assert!(r.skipped.is_empty(), "{:?}", r.skipped);
    assert_eq!(r.removed.len(), m.contents.len());
    assert_eq!(r.schemas_touched, ["wb"]);
    assert_eq!(
        fs::read_to_string(user.join("themes/new/theme.toml")).unwrap(),
        "n"
    );
    assert!(user.join("logs/a.log").is_file());
    for gone in [
        "config.toml",
        "schemas/my",
        "themes/dark",
        "extensions",
        "state/state.toml",
    ] {
        assert!(!user.join(gone).exists(), "{gone} 还在");
    }
    fs::remove_dir_all(user.join("themes/new")).unwrap();

    let empty = t.path().join("b.zip");
    full_backup(&s, &user, &empty);
    let rows: Vec<String> = contents(&empty)
        .into_values()
        .flat_map(|v| v.lines().map(str::to_string).collect::<Vec<_>>())
        .filter(|l| {
            [
                "工",
                "临",
                "恭",
                "北京",
                "时间",
                "槮",
                "disabled",
                "2026-01-02",
            ]
            .iter()
            .any(|w| l.contains(w))
        })
        .collect();
    assert!(rows.is_empty(), "{rows:?}");
    assert!(
        s.list_phrases().unwrap().iter().all(|p| p.enabled),
        "系统短语回到默认"
    );

    with_targets(&user, |x| {
        restore_backup(&pkg, &s, x, crate::merge::Strategy::Replace, None).unwrap()
    });
    let again = t.path().join("c.zip");
    full_backup(&s, &user, &again);
    assert_eq!(contents(&again), before);
}

/// 只清勾选的段；其余原样。
#[test]
fn reset_honours_sections() {
    let t = tempfile::tempdir().unwrap();
    let (s, user) = full_user(t.path());
    let pkg = t.path().join("a.zip");
    let m = full_backup(&s, &user, &pkg);
    let before = contents(&pkg);
    let r = with_targets(&user, |x| {
        reset_to_defaults(&m, &s, x, Some(&["themes".into(), "phrase".into()]))
    });
    let mut removed = r.removed.clone();
    removed.sort();
    assert_eq!(
        removed,
        [
            "data/phrases/libs.toml",
            "data/phrases/工作.phrases.dict.yaml",
            "themes/dark/theme.toml",
            "userdata/phrases.wdict",
            "userdata/system_phrases.wdict",
        ]
    );
    let after = t.path().join("b.zip");
    full_backup(&s, &user, &after);
    let after = contents(&after);
    for (k, v) in &before {
        if !removed.contains(k) {
            assert_eq!(after.get(k), Some(v), "{k}");
        }
    }
}

/// 正在外部编辑的不清、记进跳过，其余照清。
#[test]
fn reset_skips_files_under_external_edit() {
    let t = tempfile::tempdir().unwrap();
    let (s, user) = full_user(t.path());
    let m = full_backup(&s, &user, &t.path().join("a.zip"));
    s.begin_edit("phrases.dict.yaml").unwrap();
    let r = with_targets(&user, |x| reset_to_defaults(&m, &s, x, None));
    assert_eq!(
        r.skipped,
        ["userdata/phrases.wdict", "userdata/system_phrases.wdict"]
    );
    assert!(s.list_phrases().unwrap().iter().any(|p| p.text == "北京"));
}

/// 备份中途失败：同名的旧备份原样留着，不留临时文件。
#[cfg(unix)]
#[test]
fn failed_backup_keeps_the_previous_package() {
    use std::os::unix::fs::PermissionsExt;
    let t = tempfile::tempdir().unwrap();
    let s = open_store(t.path(), "a");
    let out = t.path().join("b.zip");
    fs::write(&out, "old").unwrap();
    let cfg = t.path().join("config.toml");
    fs::write(&cfg, "x").unwrap();
    fs::set_permissions(&cfg, fs::Permissions::from_mode(0o0)).unwrap();
    if fs::read(&cfg).is_ok() {
        return; // root 不受权限约束，造不出读失败
    }
    let src = BackupSources {
        user_config_file: Some(&cfg),
        ..empty_sources()
    };
    assert!(create_backup(&s, &src, &out, "0", "test", "t", &plain_opts()).is_err());
    assert_eq!(fs::read_to_string(&out).unwrap(), "old");
    assert!(!t.path().join("b.zip.tmp").exists());
}

/// 校验能发现被截断 / 改坏的包。
#[test]
fn verify_bundle_detects_damage() {
    let t = tempfile::tempdir().unwrap();
    let pkg = t.path().join("a.zip");
    pack(
        &pkg,
        &[("config/config.toml", "config", &"abc".repeat(2000))],
    );
    crate::bundle::verify_bundle(&pkg).unwrap();
    let mut b = fs::read(&pkg).unwrap();
    b[60] ^= 0xff; // 第一个条目的压缩数据
    fs::write(&pkg, &b).unwrap();
    assert!(crate::bundle::verify_bundle(&pkg).is_err());
}

/// 同步配置只带进带出：清单标明是否加密，还原与恢复默认都不碰它。
#[test]
fn sync_config_rides_along_untouched() {
    let t = tempfile::tempdir().unwrap();
    let (s, user) = full_user(t.path());
    let pkg = t.path().join("a.zip");
    let src = BackupSources {
        user_config_file: Some(&user.join("config.toml")),
        compat_file: None,
        user_schemas_dir: None,
        user_schema_overrides_dir: None,
        user_themes_dir: None,
        state_file: None,
        user_dir: None,
        skip_dirs: &[],
    };
    let make = |sync| {
        let opts = BackupOptions {
            include_stats: false,
            include_state: false,
            sync,
        };
        create_backup(&s, &src, &pkg, "1.0.0", "windows", "t", &opts).unwrap();
        crate::bundle::read_manifest(&pkg).unwrap()
    };
    make(None);
    assert!(read_sync_config(&pkg).unwrap().is_none());

    let m = make(Some(SyncConfig {
        data: b"{\"link\":\"x\"}",
        encrypted: true,
    }));
    assert_eq!(
        read_sync_config(&pkg).unwrap().unwrap(),
        b"{\"link\":\"x\"}"
    );
    let e = m.contents.iter().find(|e| e.r#type == SYNC_CONFIG).unwrap();
    assert_eq!(e.meta["encrypted"], true);
    assert_eq!(section_counts(&m)["sync"], 1);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(&pkg).unwrap().permissions().mode();
        assert_eq!(mode & 0o077, 0, "带机密的包只有本人可读");
    }

    let r = with_targets(&user, |x| {
        restore_backup(&pkg, &s, x, crate::merge::Strategy::Replace, None)
    })
    .unwrap();
    let all = [&r.restored, &r.conflicts];
    assert!(all.iter().all(|v| !v.contains(&e.path)));
    let r = with_targets(&user, |x| reset_to_defaults(&m, &s, x, None));
    assert!(r.skipped.is_empty() && !r.removed.contains(&e.path));
}
