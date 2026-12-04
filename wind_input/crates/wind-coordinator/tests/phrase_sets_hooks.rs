//! 短语集与协调器的衔接：启用的短语集条目进短语层、停用后消失、平台过滤与条目开关生效，
//! 全量重载能识别外部改动。
use std::sync::Arc;
use wind_config::Config;
use wind_coordinator::Coordinator;
use wind_coordinator::external_files::reload_dict_files;
use wind_coordinator::web_host::WebDataHost;

fn fixture(tag: &str) -> (std::path::PathBuf, Arc<Coordinator>) {
    let dir = std::env::temp_dir().join(format!("wind_pshooks_{tag}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let store = Arc::new(wind_store::Store::open(dir.join("u.redb")).unwrap());
    let c = Coordinator::new_headless_with_store(Config::default(), None, store);
    (dir, c)
}

const SET: &str = "name = \"测试集\"\n\n\
[[phrases]]\ncode = \"zzps\"\ntext = \"集内一\"\n\n\
[[phrases]]\ncode = \"zzps\"\ntext = \"集内关\"\nenabled = false\n\n\
[[phrases]]\ncode = \"zzps\"\ntext = \"别平台\"\nplatform = \"no-such-platform\"\n";

#[test]
fn enabled_set_enters_phrase_layer_and_leaves_on_disable() {
    let (dir, c) = fixture("toggle");
    let store = c.user_store().unwrap().clone();
    store.import_phrase_set("t", "", SET, None, false).unwrap();
    c.apply_user_text_changes(&["phrase_sets".to_string()]);
    assert!(c.debug_phrase_texts("zzps").is_empty(), "未启用不生效");

    store.set_phrase_set_enabled("t", true).unwrap();
    c.apply_user_text_changes(&["phrase_sets".to_string()]);
    assert_eq!(
        c.debug_phrase_texts("zzps"),
        ["集内一"],
        "条目 enabled=false 与别平台条目都不出"
    );

    store.set_phrase_set_enabled("t", false).unwrap();
    c.apply_user_text_changes(&["phrase_sets".to_string()]);
    assert!(c.debug_phrase_texts("zzps").is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn deleting_set_removes_its_entries() {
    let (dir, c) = fixture("delete");
    let store = c.user_store().unwrap().clone();
    store.import_phrase_set("t", "", SET, None, true).unwrap();
    c.apply_user_text_changes(&["phrase_sets".to_string()]);
    assert_eq!(c.debug_phrase_texts("zzps"), ["集内一"]);
    store.delete_phrase_set("t").unwrap();
    c.apply_user_text_changes(&["phrase_sets".to_string()]);
    assert!(c.debug_phrase_texts("zzps").is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn full_reload_reports_external_phrase_set_edit() {
    let (dir, c) = fixture("reload");
    let store = c.user_store().unwrap().clone();
    store.import_phrase_set("t", "", SET, None, true).unwrap();
    c.apply_user_text_changes(&["phrase_sets".to_string()]);
    let r = reload_dict_files(&*c, None).unwrap();
    assert!(!r.contains(&"phrase_sets".to_string()), "{r:?}");

    let p = wind_store::phrase_sets::source_path(store.user_text_dir(), "t");
    let mut text = std::fs::read_to_string(&p).unwrap();
    text.push_str("\n[[phrases]]\ncode = \"zzps\"\ntext = \"外部加\"\n");
    std::fs::write(&p, text).unwrap();
    let r = reload_dict_files(&*c, None).unwrap();
    assert!(r.contains(&"phrase_sets".to_string()), "{r:?}");
    assert!(c.debug_phrase_texts("zzps").contains(&"外部加".to_string()));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn set_entry_uses_label_as_category_unless_own() {
    let (dir, c) = fixture("category");
    let store = c.user_store().unwrap().clone();
    let content = "name = \"集名\"\n\n[[phrases]]\ncode = \"zzc1\"\ntext = \"无类\"\n\n\
[[phrases]]\ncode = \"zzc2\"\ntext = \"有类\"\ncategory = \"自带\"\n";
    store
        .import_phrase_set("t", "", content, None, true)
        .unwrap();
    c.apply_user_text_changes(&["phrase_sets".to_string()]);
    assert_eq!(c.debug_phrase_texts_in("zzc1", "集名"), ["无类"]);
    assert!(c.debug_phrase_texts_in("zzc1", "").is_empty());
    assert_eq!(c.debug_phrase_texts_in("zzc2", "自带"), ["有类"]);
    assert!(c.debug_phrase_texts_in("zzc2", "集名").is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn enabled_set_is_loaded_at_startup() {
    let dir = std::env::temp_dir().join(format!("wind_pshooks_start_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let store = Arc::new(wind_store::Store::open(dir.join("u.redb")).unwrap());
    store.import_phrase_set("t", "", SET, None, true).unwrap();
    let c = Coordinator::new_headless_with_store(Config::default(), None, store);
    assert_eq!(
        c.debug_phrase_texts("zzps"),
        ["集内一"],
        "启动即生效，不等重建"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn store_row_shadows_set_entry() {
    let (dir, c) = fixture("shadow");
    let store = c.user_store().unwrap().clone();
    store.import_phrase_set("t", "", SET, None, true).unwrap();
    c.apply_user_text_changes(&["phrase_sets".to_string()]);
    // 候选「删除」写的是一条禁用行：要能屏蔽集内条目
    store.set_phrase_enabled("zzps", "集内一", false).unwrap();
    c.apply_user_text_changes(&["phrase_sets".to_string()]);
    assert!(c.debug_phrase_texts("zzps").is_empty());
    // 再启用只出一条
    store.set_phrase_enabled("zzps", "集内一", true).unwrap();
    c.apply_user_text_changes(&["phrase_sets".to_string()]);
    assert_eq!(c.debug_phrase_texts("zzps"), ["集内一"]);
    let _ = std::fs::remove_dir_all(&dir);
}
