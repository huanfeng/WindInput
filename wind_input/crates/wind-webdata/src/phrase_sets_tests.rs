use crate::WebDataRpc;
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::Arc;
use wind_config::Config;
use wind_coordinator::Coordinator;
use wind_coordinator::web_host::WebDataHost;
use wind_store::Store;

struct Fx {
    dir: PathBuf,
    c: Arc<Coordinator>,
}

impl Drop for Fx {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn fx(tag: &str) -> Fx {
    let dir = std::env::temp_dir().join(format!("wind_wdps_{tag}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let store = Arc::new(Store::open(dir.join("u.redb")).unwrap());
    let c = Coordinator::new_headless_with_store(Config::default(), None, store);
    Fx { dir, c }
}

impl Fx {
    fn rpc(&self, m: &str, p: Value) -> anyhow::Result<Value> {
        self.c.web_data_rpc(m, &p)
    }
}

const SET: &str = "name = \"工具集\"\n\n\
[[phrases]]\ncode = \"zzw1\"\ntext = \"普通文字\"\n\n\
[[phrases]]\ncode = \"zzw2\"\ntext = \"$Y年$M月\"\n\n\
[[phrases]]\ncode = \"zzw3\"\ntext = \"$open(\\\"https://example.com\\\")\"\n\n\
[[phrases]]\ncode = \"zzw4\"\ntext = \"$proc.run(\\\"notepad.exe\\\")\"\n";

#[test]
fn preview_counts_effects_and_gives_examples() {
    let f = fx("preview");
    let r = f
        .rpc("phraseSets.preview", json!({"content": SET}))
        .unwrap();
    assert_eq!(r["label"], "工具集");
    assert_eq!(r["entries"], 4);
    assert_eq!(r["effects"], 2, "变量与普通文字不算");
    let ex = r["examples"].as_array().unwrap();
    assert_eq!(ex.len(), 2);
    assert_eq!(ex[0]["code"], "zzw3");
    assert_eq!(ex[0]["functions"], json!(["open"]));
    assert_eq!(ex[1]["functions"], json!(["proc.run"]));
    assert!(
        f.c.user_store()
            .unwrap()
            .list_phrase_sets()
            .unwrap()
            .is_empty(),
        "预览不落盘"
    );
}

#[test]
fn preview_limits_examples_and_rejects_bad_content() {
    let f = fx("preview_n");
    let many: String = (0..8)
        .map(|i| format!("[[phrases]]\ncode = \"c{i}\"\ntext = \"$open(\\\"x{i}\\\")\"\n"))
        .collect();
    let r = f
        .rpc("phraseSets.preview", json!({"content": many}))
        .unwrap();
    assert_eq!(
        (
            r["effects"].as_i64(),
            r["examples"].as_array().unwrap().len()
        ),
        (Some(8), 5)
    );
    assert!(
        f.rpc("phraseSets.preview", json!({"content": "[[phrases]\n"}))
            .is_err()
    );
    assert!(
        f.rpc("phraseSets.preview", json!({"content": "name = \"x\"\n"}))
            .is_err()
    );
}

#[test]
fn import_list_toggle_update_delete_round_trip() {
    let f = fx("flow");
    let r = f
        .rpc(
            "phraseSets.import",
            json!({"name": "工具集", "content": SET, "enable": false,
                   "origin": {"kind": "market", "marketId": "m1", "version": "1", "url": "u"}}),
        )
        .unwrap();
    assert_eq!(
        (r["id"].as_str(), r["entries"].as_i64()),
        (Some("工具集"), Some(4))
    );
    assert!(f.c.debug_phrase_texts("zzw1").is_empty(), "未启用不生效");

    let l = f.rpc("phraseSets.list", json!({})).unwrap();
    let it = &l[0];
    assert_eq!(it["label"], "工具集");
    assert_eq!(
        (
            it["enabled"].as_bool(),
            it["entries"].as_i64(),
            it["effects"].as_i64()
        ),
        (Some(false), Some(4), Some(2))
    );
    assert_eq!(it["modified"], false);
    assert_eq!(it["origin"]["marketId"], "m1");
    assert_eq!(it["origin"]["sha256"].as_str().unwrap().len(), 64);
    assert_eq!(it["file"], "phrase_sets/工具集.phrases.toml");

    f.rpc(
        "phraseSets.setEnabled",
        json!({"id": "工具集", "enabled": true}),
    )
    .unwrap();
    assert_eq!(
        f.c.debug_phrase_texts("zzw1"),
        ["普通文字"],
        "开关后短语层即时重建"
    );

    let new = "[[phrases]]\ncode = \"zzw1\"\ntext = \"新文字\"\n";
    let r = f
        .rpc(
            "phraseSets.update",
            json!({"id": "工具集", "content": new, "origin": {"kind": "market", "marketId": "m1", "version": "2"}}),
        )
        .unwrap();
    assert_eq!(r["entries"], 1);
    assert_eq!(f.c.debug_phrase_texts("zzw1"), ["新文字"]);
    let l = f.rpc("phraseSets.list", json!({})).unwrap();
    assert_eq!(
        (l[0]["enabled"].as_bool(), l[0]["label"].as_str()),
        (Some(true), Some("工具集"))
    );
    assert_eq!(l[0]["origin"]["version"], "2");

    f.rpc("phraseSets.delete", json!({"id": "工具集"})).unwrap();
    assert!(f.c.debug_phrase_texts("zzw1").is_empty());
    assert_eq!(f.rpc("phraseSets.list", json!({})).unwrap(), json!([]));
}

#[test]
fn import_derives_id_and_rejects_bad_input() {
    let f = fx("id");
    let r = f
        .rpc(
            "phraseSets.import",
            json!({"name": "a/b:c", "content": SET}),
        )
        .unwrap();
    assert_eq!(r["id"], "abc");
    assert_eq!(
        f.c.debug_phrase_texts("zzw1"),
        ["普通文字"],
        "enable 缺省开"
    );
    assert!(
        f.rpc("phraseSets.import", json!({"name": "///", "content": SET}))
            .is_err()
    );
    assert!(
        f.rpc("phraseSets.import", json!({"name": "abc", "content": SET}))
            .is_err(),
        "重名"
    );
    assert!(
        f.rpc(
            "phraseSets.import",
            json!({"name": "e", "content": "name = \"x\"\n"})
        )
        .is_err()
    );
    assert!(
        f.rpc("phraseSets.update", json!({"id": "abc", "content": SET}))
            .is_err(),
        "缺 origin"
    );
}

#[test]
fn update_refuses_local_set() {
    let f = fx("upd_guard");
    f.rpc(
        "phraseSets.import",
        json!({"id": "loc", "name": "loc", "content": SET}),
    )
    .unwrap();
    let o = json!({"kind": "market", "marketId": "loc", "version": "2", "url": ""});
    assert!(
        f.rpc(
            "phraseSets.update",
            json!({"id": "loc", "content": SET, "origin": o})
        )
        .is_err()
    );
}
