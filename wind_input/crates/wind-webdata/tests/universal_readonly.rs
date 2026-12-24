//! 只读模式（meta.toml 版本高于本版本）下 `universal.*` / `phraseGroups.*` 写方法一律拒绝，读方法不受影响。
use serde_json::json;
use wind_config::Config;
use wind_coordinator::Coordinator;
use wind_webdata::WebDataRpc;

#[test]
fn universal_writes_are_rejected_in_readonly_mode() {
    let root = std::env::temp_dir().join(format!("wind_wduni_ro-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("data/schemas")).unwrap();
    std::fs::create_dir_all(root.join("userdata")).unwrap();
    std::fs::create_dir_all(root.join("localdata")).unwrap();
    std::fs::write(root.join(wind_config::variant::PORTABLE_MARKER_NAME), "").unwrap();
    // SAFETY: 本二进制只有这一个用例，env 在任何路径缓存初始化之前设置。
    unsafe {
        std::env::set_var("WIND_INSTALL_ROOT", &root);
    }
    std::fs::write(
        root.join("userdata/meta.toml"),
        "format_version = 99\ndir_id = \"x\"\n",
    )
    .unwrap();
    let user = Config::user_config_dir().expect("用户目录须已重定向");
    let data = Config::data_dir();
    let (c, _rx) = Coordinator::new_headless_with_ui_at(
        Config::load(data.as_deref()).unwrap(),
        data.as_deref(),
        Some(&user),
    );
    assert!(c.storage_readonly_reason().is_some());
    for (m, p) in [
        ("universal.import", json!({"name": "a", "content": "词\n"})),
        ("universal.saveEntries", json!({"id": "a", "entries": []})),
        ("universal.setEnabled", json!({"id": "a", "enabled": true})),
        ("universal.setScope", json!({"id": "a", "offSchemas": []})),
        ("universal.delete", json!({"id": "a"})),
        (
            "phraseGroups.import",
            json!({"name": "a", "content": "[[phrases]]\ncode = \"a\"\ntext = \"b\"\n"}),
        ),
        (
            "phraseGroups.update",
            json!({"id": "a", "content": "", "origin": {"kind": "market"}}),
        ),
        (
            "phraseGroups.setEnabled",
            json!({"id": "a", "enabled": true}),
        ),
        (
            "phraseGroups.setScope",
            json!({"id": "a", "offSchemas": []}),
        ),
        ("phraseGroups.reset", json!({"id": "a"})),
        ("phraseGroups.delete", json!({"id": "a"})),
        ("phraseLibs.create", json!({"name": "a"})),
        ("phraseLibs.rename", json!({"name": "a", "newName": "b"})),
        ("phraseLibs.delete", json!({"name": "a"})),
        (
            "phraseLibs.setEnabled",
            json!({"name": "a", "enabled": true}),
        ),
        (
            "phraseLibs.setScope",
            json!({"name": "a", "offSchemas": []}),
        ),
        (
            "phraseLibs.add",
            json!({"name": "a", "code": "x", "text": "y"}),
        ),
        (
            "phraseLibs.update",
            json!({"name": "a", "code": "x", "text": "y"}),
        ),
        (
            "phraseLibs.remove",
            json!({"name": "a", "code": "x", "text": "y"}),
        ),
        (
            "phraseLibs.setEntryEnabled",
            json!({"name": "a", "code": "x", "text": "y", "enabled": true}),
        ),
        ("phraseLibs.clear", json!({"name": "a"})),
    ] {
        let e = c.web_data_rpc(m, &p).unwrap_err().to_string();
        assert!(e.contains("99"), "{m}: {e}");
    }
    let _ = std::fs::remove_dir_all(&root);
}
