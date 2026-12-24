use super::*;

#[test]
fn raw_section_splits_files_from_exported_tables() {
    let d = Path::new("/data");
    for (rel, want) in [
        ("phrases/我的.phrases.dict.yaml", Some("phrase")),
        ("phrases/libs.toml", Some("phrase")),
        ("phrases/a.phrases.toml", Some("phrase")),
        ("phrases/index.toml", Some("phrase")),
        ("universal/人名.dict.yaml", Some("dict")),
        ("universal/index.toml", Some("dict")),
        ("pinyin/dicts/成语.dict.yaml", Some("dict")),
        ("pinyin/dicts.toml", Some("dict")),
        (crate::MISREAD_FILE, Some("dict")),
        // 逐表导出的
        ("phrases.dict.yaml", None),
        ("pinyin/user.dict.yaml", None),
        ("pinyin/freq.table.yaml", None),
        ("stats/2026-12.toml", None),
        // 不认识的与越界的
        ("phrases.sys_hash", None),
        (".x/dicts.toml", None),
        ("x /dicts.toml", None),
        (".x/dicts/a.dict.yaml", None),
        ("../config.toml", None),
        ("phrases/../../a.phrases.toml", None),
    ] {
        assert_eq!(raw_section(d, rel), want, "{rel}");
    }
}

#[test]
fn merge_registry_appends_only_restored_and_unregistered() {
    let local = "# 说明\n[[lib]]\nid = \"甲\"\nenabled = true\n";
    let incoming = "[[lib]]\nid = \"甲\"\nenabled = false\n\
                    [[lib]]\nid = \"乙\"\nenabled = false\noff_schemas = [\"english\"]\n\
                    [[lib]]\nid = \"丙\"\nenabled = false\n";
    let restored = |p: &str| p == "phrases/乙.phrases.dict.yaml";
    let out = merge_registry("phrases/libs.toml", local, incoming, &restored).unwrap();
    assert!(out.starts_with("# 说明\n"), "{out}");
    let t: toml::Table = toml::from_str(&out).unwrap();
    let libs = t["lib"].as_array().unwrap();
    assert_eq!(libs.len(), 2, "{out}");
    assert_eq!(libs[0]["enabled"].as_bool(), Some(true), "本机的不动");
    assert_eq!(libs[1]["id"].as_str(), Some("乙"));
    assert_eq!(libs[1]["off_schemas"][0].as_str(), Some("english"));

    // 条目删光后的登记文件
    let out = merge_registry(
        "phrases/libs.toml",
        "# 说明\nlib = []\n",
        incoming,
        &restored,
    );
    let t: toml::Table = toml::from_str(&out.unwrap()).unwrap();
    assert_eq!(t["lib"].as_array().unwrap().len(), 1);

    assert!(merge_registry("phrases/libs.toml", local, incoming, &|_| false).is_none());
    assert!(merge_registry("phrases/libs.toml", "坏 [", incoming, &restored).is_none());
    assert!(merge_registry("pinyin/dicts.toml", local, incoming, &restored).is_none());
}
