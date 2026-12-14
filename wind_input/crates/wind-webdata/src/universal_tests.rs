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
    let dir = std::env::temp_dir().join(format!("wind_wduni_{tag}_{}", std::process::id()));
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

const UNIVERSAL: &str = "---\nname: \"地名\"\nversion: \"1\"\ngroup: \"地理\"\ncolumns: [text, pinyin, weight]\n...\n北京\tbei jing\t100\n上海\tshang hai\t\n";

#[test]
fn import_autodetects_universal_format() {
    let f = fx("auto_u");
    let r = f
        .rpc(
            "universal.import",
            json!({"name": "地名", "content": UNIVERSAL}),
        )
        .unwrap();
    assert_eq!(r["id"], "地名");
    assert_eq!(r["entries"], 2);
    assert_eq!(r["badLines"], 0);
}

#[test]
fn import_autodetects_wordlist() {
    let f = fx("auto_w");
    let r = f
        .rpc(
            "universal.import",
            json!({"name": "词表", "content": "# 注释\n苹果\n香蕉\n"}),
        )
        .unwrap();
    assert_eq!(r["entries"], 2);
    let e = f.rpc("universal.entries", json!({"id": "词表"})).unwrap();
    assert_eq!(e["items"][0]["text"], "苹果");
    assert!(e["items"][0]["pinyin"].is_null());
}

#[test]
fn import_derives_id_and_rejects_empty() {
    let f = fx("id");
    let r = f
        .rpc(
            "universal.import",
            json!({"name": "a/b:c", "content": "词\n", "format": "wordlist"}),
        )
        .unwrap();
    assert_eq!(r["id"], "abc");
    assert!(
        f.rpc(
            "universal.import",
            json!({"name": "///", "content": "词\n"})
        )
        .is_err()
    );
    assert!(
        f.rpc(
            "universal.import",
            json!({"name": "空", "content": "# 只有注释\n"})
        )
        .is_err()
    );
    assert!(
        f.rpc(
            "universal.import",
            json!({"name": "x", "content": "词", "format": "bogus"})
        )
        .is_err()
    );
}

#[test]
fn list_reports_registration_and_status_shape() {
    let f = fx("list");
    f.rpc(
        "universal.import",
        json!({"name": "地名", "content": UNIVERSAL, "enable": false}),
    )
    .unwrap();
    f.c.engine_mgr().refresh_universal();
    let l = f.rpc("universal.list", json!({})).unwrap();
    let it = &l[0];
    assert_eq!(it["id"], "地名");
    assert_eq!(it["enabled"], false);
    assert_eq!(it["entries"], 2);
    assert_eq!(it["group"], "地理");
    assert_eq!(it["offSchemas"], json!([]));
    assert!(it["file"].is_string());
    assert!(it["status"].is_array());
    assert!(it.get("origin").is_none());
}

#[test]
fn entries_filter_and_paging() {
    let f = fx("entries");
    f.rpc(
        "universal.import",
        json!({"name": "d", "content": UNIVERSAL}),
    )
    .unwrap();
    let e = f
        .rpc("universal.entries", json!({"id": "d", "query": "hai"}))
        .unwrap();
    assert_eq!(e["total"], 1);
    assert_eq!(e["items"][0]["text"], "上海");
    assert!(e["items"][0]["weight"].is_null());
    let e = f
        .rpc(
            "universal.entries",
            json!({"id": "d", "offset": 1, "limit": 1}),
        )
        .unwrap();
    assert_eq!(e["total"], 2);
    assert_eq!(e["items"].as_array().unwrap().len(), 1);
    let e = f
        .rpc("universal.entries", json!({"id": "d", "query": "北"}))
        .unwrap();
    assert_eq!(e["items"][0]["weight"], 100);
}

#[test]
fn save_entries_replaces_body() {
    let f = fx("save");
    f.rpc(
        "universal.import",
        json!({"name": "d", "content": UNIVERSAL}),
    )
    .unwrap();
    let r = f
        .rpc(
            "universal.saveEntries",
            json!({"id": "d", "entries": [
                {"text": "天津", "pinyin": "tian jin", "weight": 5},
                {"text": "重庆"},
            ]}),
        )
        .unwrap();
    assert_eq!(r["entries"], 2);
    let e = f.rpc("universal.entries", json!({"id": "d"})).unwrap();
    assert_eq!(e["total"], 2);
    assert_eq!(e["items"][0]["text"], "天津");
    assert_eq!(e["items"][1]["pinyin"], Value::Null);
    assert!(
        f.rpc(
            "universal.saveEntries",
            json!({"id": "d", "entries": [{"text": "x", "weight": "bad"}]})
        )
        .is_err()
    );
}

#[test]
fn enable_scope_delete_and_status() {
    let f = fx("toggle");
    f.rpc(
        "universal.import",
        json!({"name": "d", "content": UNIVERSAL}),
    )
    .unwrap();
    f.rpc("universal.setEnabled", json!({"id": "d", "enabled": false}))
        .unwrap();
    f.rpc(
        "universal.setScope",
        json!({"id": "d", "offSchemas": ["wubi86"]}),
    )
    .unwrap();
    let l = f.rpc("universal.list", json!({})).unwrap();
    assert_eq!(l[0]["enabled"], false);
    assert_eq!(l[0]["offSchemas"], json!(["wubi86"]));
    assert!(
        f.rpc("universal.status", json!({"id": "d"}))
            .unwrap()
            .is_array()
    );
    f.rpc("universal.delete", json!({"id": "d"})).unwrap();
    assert_eq!(f.rpc("universal.list", json!({})).unwrap(), json!([]));
    assert!(f.rpc("universal.delete", json!({"id": "d"})).is_err());
}

#[test]
fn write_requests_request_derive_work() {
    let f = fx("notify");
    let mgr = f.c.engine_mgr();
    mgr.wait_universal_work(std::time::Duration::ZERO);
    f.rpc(
        "universal.import",
        json!({"name": "d", "content": UNIVERSAL}),
    )
    .unwrap();
    assert!(mgr.wait_universal_work(std::time::Duration::ZERO));
}

#[test]
fn market_import_records_origin_and_update_keeps_switches() {
    let f = fx("market");
    let origin = json!({"kind": "market", "marketId": "m1", "version": "1", "sha256": "forged",
        "url": "https://theme.windinput.com/api/v1/packages/m1/download.wpkg"});
    f.rpc(
        "universal.import",
        json!({"id": "m1", "name": "m1", "content": UNIVERSAL, "origin": origin, "enable": false}),
    )
    .unwrap();
    f.rpc(
        "universal.setScope",
        json!({"id": "m1", "offSchemas": ["wubi86"]}),
    )
    .unwrap();
    let l = f.rpc("universal.list", json!({})).unwrap();
    let o = &l[0]["origin"];
    assert_eq!(o["version"], "1");
    assert_ne!(o["sha256"], "forged", "sha256 由 core 算");
    assert!(o["url"].as_str().unwrap().starts_with("https://"));
    assert_eq!(l[0]["modified"], false);

    f.rpc(
        "universal.saveEntries",
        json!({"id": "m1", "entries": [{"text": "改过"}]}),
    )
    .unwrap();
    assert_eq!(
        f.rpc("universal.list", json!({})).unwrap()[0]["modified"],
        true
    );

    let mut o2 = origin.clone();
    o2["version"] = json!("2");
    let r = f
        .rpc(
            "universal.update",
            json!({"id": "m1", "content": UNIVERSAL, "origin": o2}),
        )
        .unwrap();
    assert_eq!(r["entries"], 2);
    let l = f.rpc("universal.list", json!({})).unwrap();
    assert_eq!(l[0]["origin"]["version"], "2");
    assert_eq!(l[0]["modified"], false);
    assert_eq!(l[0]["enabled"], false, "更新不动开关");
    assert_eq!(l[0]["offSchemas"], json!(["wubi86"]), "更新不动范围");
    assert!(
        f.rpc(
            "universal.update",
            json!({"id": "m1", "content": UNIVERSAL})
        )
        .is_err(),
        "缺 origin"
    );
}

#[test]
fn update_refuses_local_or_other_market_dict() {
    let f = fx("upd_guard");
    f.rpc(
        "universal.import",
        json!({"id": "loc", "name": "loc", "content": UNIVERSAL}),
    )
    .unwrap();
    let o = json!({"kind": "market", "marketId": "loc", "version": "2", "url": ""});
    assert!(
        f.rpc(
            "universal.update",
            json!({"id": "loc", "content": UNIVERSAL, "origin": o})
        )
        .is_err(),
        "本地导入的库不能被在线更新覆盖"
    );
    let o1 = json!({"kind": "market", "marketId": "m", "version": "1", "url": ""});
    f.rpc(
        "universal.import",
        json!({"id": "mk", "name": "mk", "content": UNIVERSAL, "origin": o1}),
    )
    .unwrap();
    let other = json!({"kind": "market", "marketId": "other", "version": "2", "url": ""});
    assert!(
        f.rpc(
            "universal.update",
            json!({"id": "mk", "content": UNIVERSAL, "origin": other})
        )
        .is_err(),
        "别的市场条目不能覆盖"
    );
}
