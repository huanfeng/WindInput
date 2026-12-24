//! 通用词库：登记、派生、挂载、范围与重建。自造夹具，不依赖 build_dev/data。

use std::path::PathBuf;
use std::sync::Arc;
use wind_config::Config;
use wind_engine::EngineManager;
use wind_store::Store;

struct Fx {
    dir: PathBuf,
    id: String,
    store: Arc<Store>,
}

impl Drop for Fx {
    fn drop(&mut self) {
        if let Some(cache) = Config::cache_dir() {
            let _ = std::fs::remove_dir_all(cache.join(&self.id));
        }
        if let Some(r) = wind_engine::manager::universal::derived_root(self.store.user_text_dir()) {
            let _ = std::fs::remove_dir_all(r);
        }
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

impl Fx {
    fn new(tag: &str, schema_toml: &dyn Fn(&str) -> String, main: &str) -> Fx {
        let id = format!("zz_uni_{tag}_{}", std::process::id());
        let dir = std::env::temp_dir().join(format!("wind_uni_{id}"));
        let _ = std::fs::remove_dir_all(&dir);
        let s = dir.join("schemas");
        std::fs::create_dir_all(s.join(&id)).unwrap();
        std::fs::write(s.join(format!("{id}.schema.toml")), schema_toml(&id)).unwrap();
        std::fs::write(s.join(format!("{id}/main.dict.yaml")), main).unwrap();
        let store = Arc::new(Store::open(dir.join("u.redb")).unwrap());
        Fx { dir, id, store }
    }

    fn manager(&self) -> EngineManager {
        let mut cfg = Config::default();
        cfg.schema.available = vec![self.id.clone()];
        cfg.schema.active = self.id.clone();
        EngineManager::with_store_override(
            &cfg,
            Some(&self.dir),
            Some(self.store.clone()),
            Some(self.dir.join("ov")),
        )
    }

    fn uni_dir(&self) -> PathBuf {
        self.store.user_text_dir().join("universal")
    }

    /// 写源文件与登记。`regs`：`(id, enabled, off_schemas)`。
    fn universal(&self, files: &[(&str, &str)], regs: &[(&str, bool, &[&str])]) {
        let d = self.uni_dir();
        std::fs::create_dir_all(&d).unwrap();
        for (id, body) in files {
            std::fs::write(d.join(format!("{id}.dict.yaml")), body).unwrap();
        }
        let mut idx = String::new();
        for (id, on, off) in regs {
            let off: Vec<String> = off.iter().map(|s| format!("\"{s}\"")).collect();
            idx.push_str(&format!(
                "[[dict]]\nid = \"{id}\"\nenabled = {on}\noff_schemas = [{}]\n\n",
                off.join(", ")
            ));
        }
        std::fs::write(d.join("index.toml"), idx).unwrap();
    }
}

fn texts(m: &EngineManager, id: &str, input: &str) -> Vec<String> {
    m.convert_with(id, input, 20)
        .candidates
        .into_iter()
        .map(|c| c.text)
        .collect()
}

fn has_layer(m: &EngineManager, id: &str, uid: &str) -> bool {
    m.schema_merged(id)
        .unwrap()
        .dictionaries
        .iter()
        .any(|d| d.id == format!("universal:{uid}"))
}

fn codetable_toml(id: &str) -> String {
    format!(
        "[schema]\nid = \"{id}\"\nname = \"测\"\n[engine]\ntype = \"codetable\"\n\
         [engine.codetable]\nmax_code_length = 4\n\
         [[dictionaries]]\nid = \"main\"\npath = \"{id}/main.dict.yaml\"\ntype = \"rime_codetable\"\ndefault = true\n\
         [encoder]\nmax_word_length = 10\n\
         [[encoder.rules]]\nlength_equal = 2\nformula = \"AaAbBaBb\"\n\
         [[encoder.rules]]\nlength_equal = 3\nformula = \"AaBaCaCb\"\n"
    )
}

const CT_MAIN: &str = "---\nname: main\ncolumns: [text, code, weight]\n...\n\
    中\tkhkg\t100\n国\tlgyi\t100\n人\twwww\t100\n";

const TERMS: &str = "---\nname: 术语\nkind: universal\n...\n中国\n中国人\t\t9000\n";

#[test]
fn disabled_universal_is_not_mounted() {
    let fx = Fx::new("off", &codetable_toml, CT_MAIN);
    let uid = format!("t{}", std::process::id());
    fx.universal(&[(&uid, TERMS)], &[(&uid, false, &[])]);
    let m = fx.manager();
    let _ = texts(&m, &fx.id, "khlg");
    assert!(m.refresh_universal().is_empty());
    assert!(!has_layer(&m, &fx.id, &uid));
    assert!(!texts(&m, &fx.id, "khlg").contains(&"中国".to_string()));
}

#[test]
fn enabled_universal_derives_then_mounts() {
    let fx = Fx::new("on", &codetable_toml, CT_MAIN);
    let uid = format!("t{}", std::process::id());
    fx.universal(&[(&uid, TERMS)], &[(&uid, true, &[])]);
    let m = fx.manager();
    assert!(
        !texts(&m, &fx.id, "khlg").contains(&"中国".to_string()),
        "派生前不挂"
    );
    assert_eq!(m.refresh_universal(), vec![fx.id.clone()]);
    assert!(has_layer(&m, &fx.id, &uid));
    assert_eq!(texts(&m, &fx.id, "khlg")[0], "中国");
    assert_eq!(texts(&m, &fx.id, "klww")[0], "中国人");
    let st = m.universal_status(&uid);
    assert_eq!(st.len(), 1);
    assert_eq!((st[0].state, st[0].rows, st[0].failed), ("ready", 2, 0));
    // 派生键没变：不重写、不失效
    assert!(m.refresh_universal().is_empty());
}

#[test]
fn off_schemas_excludes_only_listed_schema() {
    let fx = Fx::new("scope", &codetable_toml, CT_MAIN);
    let uid = format!("t{}", std::process::id());
    fx.universal(&[(&uid, TERMS)], &[(&uid, true, &[fx.id.as_str()])]);
    let m = fx.manager();
    let _ = texts(&m, &fx.id, "khlg");
    assert!(m.refresh_universal().is_empty());
    assert!(!has_layer(&m, &fx.id, &uid));
}

#[test]
fn source_change_rebuilds_and_detects_external_edit() {
    let fx = Fx::new("edit", &codetable_toml, CT_MAIN);
    let uid = format!("t{}", std::process::id());
    fx.universal(&[(&uid, TERMS)], &[(&uid, true, &[])]);
    let m = fx.manager();
    let _ = texts(&m, &fx.id, "khlg");
    m.refresh_universal();
    assert!(!m.universal_changed());
    std::fs::write(
        fx.uni_dir().join(format!("{uid}.dict.yaml")),
        "---\nname: 术语\n...\n国人\n",
    )
    .unwrap();
    assert!(m.universal_changed(), "外部改了源文件");
    m.invalidate_universal();
    let _ = texts(&m, &fx.id, "lgww");
    assert_eq!(m.refresh_universal(), vec![fx.id.clone()]);
    assert_eq!(texts(&m, &fx.id, "lgww")[0], "国人");
    assert!(!texts(&m, &fx.id, "khlg").contains(&"中国".to_string()));
}

#[test]
fn unencodable_words_are_counted() {
    let fx = Fx::new("fail", &codetable_toml, CT_MAIN);
    let uid = format!("t{}", std::process::id());
    fx.universal(
        &[(&uid, "---\nname: x\n...\n中国\n中某\n")],
        &[(&uid, true, &[])],
    );
    let m = fx.manager();
    let _ = texts(&m, &fx.id, "khlg");
    m.refresh_universal();
    let st = m.universal_status(&uid);
    assert_eq!((st[0].rows, st[0].failed), (1, 1));
}

#[test]
fn deregistered_universal_derived_file_is_swept() {
    let fx = Fx::new("sweep", &codetable_toml, CT_MAIN);
    let uid = format!("t{}", std::process::id());
    fx.universal(&[(&uid, TERMS)], &[(&uid, true, &[])]);
    let m = fx.manager();
    let _ = texts(&m, &fx.id, "khlg");
    m.refresh_universal();
    let root = wind_engine::manager::universal::derived_root(fx.store.user_text_dir()).unwrap();
    let f = root.join(&fx.id).join(format!("{uid}.dict.yaml"));
    assert!(f.is_file());
    std::fs::remove_file(fx.uni_dir().join(format!("{uid}.dict.yaml"))).unwrap();
    m.refresh_universal();
    assert!(!f.exists());
}

fn pinyin_toml(id: &str) -> String {
    format!(
        "[schema]\nid = \"{id}\"\nname = \"拼\"\n[engine]\ntype = \"pinyin\"\n\
         [[dictionaries]]\nid = \"main\"\npath = \"{id}/main.dict.yaml\"\ntype = \"rime_pinyin\"\ndefault = true\n"
    )
}

#[test]
fn pinyin_universal_uses_explicit_pinyin_and_generates_the_rest() {
    let fx = Fx::new(
        "py",
        &pinyin_toml,
        "---\nname: main\n...\n行\txing\t100\n行\thang\t60\n人\tren\t100\n厚\thou\t100\n积\tji\t100\n",
    );
    let uid = format!("t{}", std::process::id());
    fx.universal(
        &[(&uid, "---\nname: 词\n...\n厚积\thou ji\n行人\n")],
        &[(&uid, true, &[])],
    );
    let m = fx.manager();
    let _ = texts(&m, &fx.id, "houji");
    assert_eq!(m.refresh_universal(), vec!["pinyin".to_string()]);
    assert_eq!(texts(&m, &fx.id, "houji")[0], "厚积");
    assert_eq!(texts(&m, &fx.id, "xingren")[0], "行人");
    assert!(
        texts(&m, &fx.id, "hangren").contains(&"行人".to_string()),
        "备选读音"
    );
}

#[test]
fn hand_edited_registration_remounts_on_next_refresh() {
    let fx = Fx::new("regedit", &codetable_toml, CT_MAIN);
    let uid = format!("t{}", std::process::id());
    fx.universal(&[(&uid, TERMS)], &[(&uid, true, &[])]);
    let m = fx.manager();
    assert!(m.universal_changed(), "没复核过、目录在：按变了算");
    let _ = texts(&m, &fx.id, "khlg");
    m.refresh_universal();
    assert!(has_layer(&m, &fx.id, &uid));
    // 只改登记、不走 dict.reload：派生文件不用重建，但下一轮复核要按新登记重挂
    fx.universal(&[], &[(&uid, false, &[])]);
    assert!(m.refresh_universal().is_empty());
    let _ = texts(&m, &fx.id, "khlg");
    assert!(!has_layer(&m, &fx.id, &uid));
    assert!(m.universal_status(&uid).is_empty(), "停用后不留旧状态");
}
