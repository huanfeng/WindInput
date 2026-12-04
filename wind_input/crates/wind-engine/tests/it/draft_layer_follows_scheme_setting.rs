//! 草稿层是否挂进码表引擎，要跟随「方案级」自动造词开关。
//!
//! 类型级全局设置只从默认层生效后，用户在设置页开的自动造词写进方案文件，全局基线
//! 仍是 false。落库侧按方案取值所以照常造词，引擎构建侧若读全局基线就不挂草稿层，
//! 造出来的词永远召不回。自造夹具，不依赖 build_dev/data。

use std::path::{Path, PathBuf};
use std::sync::Arc;
use wind_config::Config;
use wind_engine::EngineManager;

fn uid(tag: &str) -> String {
    format!("zz_dls_{tag}_{}", std::process::id())
}

struct Cleanup {
    id: String,
    dir: PathBuf,
}
impl Drop for Cleanup {
    fn drop(&mut self) {
        if let Some(cache) = Config::cache_dir() {
            let _ = std::fs::remove_dir_all(cache.join(&self.id));
        }
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn write_fixture(dir: &Path, id: &str) {
    let s = dir.join("schemas");
    std::fs::create_dir_all(s.join(id)).unwrap();
    let toml = format!(
        "[schema]\nid = \"{id}\"\nname = \"测影\"\n[engine]\ntype = \"codetable\"\n\
         [engine.codetable]\nmax_code_length = 4\n\
         [[dictionaries]]\nid = \"{id}_main\"\npath = \"{id}/main.dict.yaml\"\ntype = \"rime_codetable\"\ndefault = true\n"
    );
    std::fs::write(s.join(format!("{id}.schema.toml")), toml).unwrap();
    let dict = "---\nname: main\nversion: \"1\"\ncolumns:\n  - code\n  - text\n  - weight\n...\n\
                uuik\t立场\t30\n";
    std::fs::write(s.join(format!("{id}/main.dict.yaml")), dict).unwrap();
}

/// `scheme_enabled`：方案文件里是否写了 `[engine.codetable.auto_phrase] enabled = true`。
/// 全局基线（`Config::default()`）恒为关。
fn recalled(tag: &str, scheme_enabled: bool) -> bool {
    let id = uid(tag);
    let dir = std::env::temp_dir().join(format!("wind_dls_{id}"));
    let _ = std::fs::remove_dir_all(&dir);
    let ov = dir.join("ov");
    std::fs::create_dir_all(&ov).unwrap();
    let _g = Cleanup {
        id: id.clone(),
        dir: dir.clone(),
    };
    write_fixture(&dir, &id);
    if scheme_enabled {
        std::fs::write(
            ov.join(format!("{id}.toml")),
            "[engine.codetable.auto_phrase]\nenabled = true\n",
        )
        .unwrap();
    }
    let store = Arc::new(wind_store::Store::open(dir.join("user_data.db")).unwrap());
    store
        .add_drafts(&id, &[("uuiv".to_string(), "自造草稿".to_string())])
        .unwrap();
    let mut cfg = Config::default();
    assert!(!cfg.schema.codetable.auto_phrase.enabled);
    cfg.schema.available = vec![id.clone()];
    cfg.schema.active = id;
    let m = EngineManager::with_store_override(&cfg, Some(&dir), Some(store), Some(ov));
    m.convert("uuiv", 20)
        .candidates
        .iter()
        .any(|c| c.text == "自造草稿")
}

#[test]
fn draft_is_recalled_when_scheme_enables_auto_phrase() {
    assert!(recalled("on", true));
}

#[test]
fn draft_stays_hidden_when_auto_phrase_is_off() {
    assert!(!recalled("off", false));
}

/// 运行中经设置页写方案设置打开开关：引擎随失效重建，草稿层立刻挂上。
#[test]
fn enabling_auto_phrase_at_runtime_attaches_the_draft_layer() {
    let id = uid("live");
    let dir = std::env::temp_dir().join(format!("wind_dls_{id}"));
    let _ = std::fs::remove_dir_all(&dir);
    let ov = dir.join("ov");
    std::fs::create_dir_all(&ov).unwrap();
    let _g = Cleanup {
        id: id.clone(),
        dir: dir.clone(),
    };
    write_fixture(&dir, &id);
    let store = Arc::new(wind_store::Store::open(dir.join("user_data.db")).unwrap());
    store
        .add_drafts(&id, &[("uuiv".to_string(), "自造草稿".to_string())])
        .unwrap();
    let mut cfg = Config::default();
    cfg.schema.available = vec![id.clone()];
    cfg.schema.active = id.clone();
    let m = EngineManager::with_store_override(&cfg, Some(&dir), Some(store), Some(ov));
    let has = |m: &EngineManager| {
        m.convert("uuiv", 20)
            .candidates
            .iter()
            .any(|c| c.text == "自造草稿")
    };
    assert!(!has(&m), "前提：开关关着时草稿不出现");

    let value: toml::Value =
        toml::from_str("[engine.codetable.auto_phrase]\nenabled = true\n").unwrap();
    m.write_schema_override(&id, &value).unwrap();

    assert!(has(&m), "写入方案设置后草稿层应挂上");
}
