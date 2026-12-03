//! 码表造词的构词码口径：带 stem 的字用其全部 stem，其余字用同长有效全码，词组按组合出多码。

use std::path::PathBuf;

use wind_config::Config;
use wind_engine::EngineManager;

const SCHEMA: &str = "stemt";
const STEM_HEAD: &str =
    "---\nname: stemt\ncolumns:\n  - text\n  - code\n  - weight\n  - stem\n...\n";
const PLAIN_HEAD: &str = "---\nname: stemt\n...\n";

const SCHEMA_TOML: &str = r#"
[schema]
id = "stemt"
name = "stem 测试"

[engine]
type = "codetable"

[engine.codetable]
max_code_length = 4

[[dictionaries]]
id = "stemt_main"
path = "stemt/stemt.dict.yaml"
type = "rime_codetable"
default = true

[encoder]
max_word_length = 10

[[encoder.rules]]
length_equal = 2
formula = "AaAbBaBb"

[[encoder.rules]]
length_equal = 3
formula = "AaBaCaCb"
"#;

/// 每个用例一份独立数据目录，用完即删。
struct Fixture {
    dir: PathBuf,
    mgr: EngineManager,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn fixture(tag: &str, head: &str, body: &str) -> Fixture {
    let dir = std::env::temp_dir().join(format!("wi-stem-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let schemas = dir.join("schemas");
    std::fs::create_dir_all(schemas.join(SCHEMA)).unwrap();
    std::fs::write(schemas.join(format!("{SCHEMA}.schema.toml")), SCHEMA_TOML).unwrap();
    std::fs::write(
        schemas.join(SCHEMA).join("stemt.dict.yaml"),
        format!("{head}{body}"),
    )
    .unwrap();
    let mut cfg = Config::default();
    cfg.schema.available = vec![SCHEMA.to_string()];
    cfg.schema.active = SCHEMA.to_string();
    let mgr = EngineManager::new(&cfg, Some(&dir));
    Fixture { dir, mgr }
}

#[test]
fn stem_overrides_codes_when_forming_words() {
    let f = fixture(
        "override",
        STEM_HEAD,
        "班\tpnaa\t100\n班\tnpaa\t50\tnpaa\n级\tjiaa\t100\n",
    );
    assert_eq!(
        f.mgr.encode_word_codes(SCHEMA, "班级", &[]).unwrap(),
        vec!["npji"]
    );
    assert_eq!(f.mgr.encode_word(SCHEMA, "班级").unwrap(), "npji");
}

#[test]
fn all_stems_participate() {
    let f = fixture(
        "allstems",
        STEM_HEAD,
        "的\tu\t9\tun\n的\tuni\t9\tud\n人\tren\t9\n",
    );
    assert_eq!(
        f.mgr.encode_word_codes(SCHEMA, "的人", &[]).unwrap(),
        vec!["unre", "udre"]
    );
}

#[test]
fn without_stem_all_significant_full_codes_participate() {
    let f = fixture(
        "plain",
        PLAIN_HEAD,
        "班\tpnaa\t100\n班\tnpaa\t50\n级\tjiaa\t100\n",
    );
    assert_eq!(
        f.mgr.encode_word_codes(SCHEMA, "班级", &[]).unwrap(),
        vec!["pnji", "npji"]
    );
    assert_eq!(f.mgr.encode_word(SCHEMA, "班级").unwrap(), "pnji");
    assert_eq!(
        f.mgr.encode_words_all(SCHEMA, &["班级", "某"]),
        vec![vec!["pnji".to_string(), "npji".to_string()], vec![]]
    );
    assert_eq!(
        f.mgr.encode_words(SCHEMA, &["班级", "某"]),
        vec!["pnji", ""]
    );
}

#[test]
fn single_char_uses_full_code_not_stem() {
    let f = fixture(
        "single",
        STEM_HEAD,
        "班\tpnaa\t100\n班\tnpaa\t50\tnpaa\n级\tjiaa\t100\n",
    );
    assert_eq!(f.mgr.encode_word(SCHEMA, "班").unwrap(), "pnaa");
    assert_eq!(
        f.mgr.encode_word_codes(SCHEMA, "班", &[]).unwrap(),
        vec!["pnaa", "npaa"]
    );
}

#[test]
fn hint_does_not_override_stem() {
    let f = fixture(
        "hint",
        STEM_HEAD,
        "班\tpnaa\t100\n班\tnpaa\t50\tnpaa\n级\tjiaa\t100\n",
    );
    let hints = vec![('班', "pn".to_string())];
    assert_eq!(
        f.mgr.encode_word_codes(SCHEMA, "班级", &hints).unwrap(),
        vec!["npji"]
    );
}
