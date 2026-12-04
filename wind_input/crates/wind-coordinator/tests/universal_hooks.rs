//! 通用词库与协调器的衔接：`universal` 变更项触发复核，全量重载能识别外部改动。
use std::sync::Arc;
use std::time::Duration;
use wind_config::Config;
use wind_coordinator::Coordinator;
use wind_coordinator::external_files::reload_dict_files;
use wind_coordinator::web_host::WebDataHost;
use wind_store::universal::{UDict, UEntry};

fn fixture(tag: &str) -> (std::path::PathBuf, Arc<Coordinator>) {
    let dir = std::env::temp_dir().join(format!("wind_udhooks_{tag}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let store = Arc::new(wind_store::Store::open(dir.join("u.redb")).unwrap());
    let c = Coordinator::new_headless_with_store(Config::default(), None, store);
    (dir, c)
}

fn dict(text: &str) -> UDict {
    UDict {
        name: "测".into(),
        version: "1".into(),
        entries: vec![UEntry {
            text: text.into(),
            pinyin: None,
            weight: None,
        }],
        ..Default::default()
    }
}

#[test]
fn universal_change_requests_derive_work() {
    let (dir, c) = fixture("notify");
    assert!(!c.engine_mgr().wait_universal_work(Duration::ZERO));
    c.apply_user_text_changes(&["universal".to_string()]);
    assert!(c.engine_mgr().wait_universal_work(Duration::ZERO));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn full_reload_reports_external_universal_edit() {
    let (dir, c) = fixture("reload");
    let store = c.user_store().unwrap().clone();
    store
        .import_universal("a", &dict("甲"), None, true)
        .unwrap();
    c.engine_mgr().refresh_universal();
    let r = reload_dict_files(&*c, None).unwrap();
    assert!(!r.contains(&"universal".to_string()), "{r:?}");

    let p = wind_store::universal::source_path(store.user_text_dir(), "a");
    let mut text = std::fs::read_to_string(&p).unwrap();
    text.push_str("乙\n");
    std::fs::write(&p, text).unwrap();
    let r = reload_dict_files(&*c, None).unwrap();
    assert!(r.contains(&"universal".to_string()), "{r:?}");
    let _ = std::fs::remove_dir_all(&dir);
}
