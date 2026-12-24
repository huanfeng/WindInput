use crate::WebDataRpc;
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::Arc;
use wind_config::Config;
use wind_coordinator::Coordinator;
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
    let dir = std::env::temp_dir().join(format!("wind_wdpl_{tag}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("data")).unwrap();
    let store = Arc::new(Store::open(dir.join("u.redb")).unwrap());
    let c = Coordinator::new_headless_with_store(Config::default(), Some(&dir.join("data")), store);
    Fx { dir, c }
}

impl Fx {
    fn rpc(&self, m: &str, p: Value) -> anyhow::Result<Value> {
        self.c.web_data_rpc(m, &p)
    }
    fn texts(&self, code: &str) -> Vec<String> {
        self.c.debug_phrase_texts(code)
    }
}

/// 创建、加词、改词、停用、整库开关、改名、删除一条龙，且每步都反映到输入层。
#[test]
fn lib_lifecycle_reaches_input_layer() {
    let f = fx("life");
    f.rpc("phraseLibs.create", json!({"name": "工作"})).unwrap();
    assert!(f.rpc("phraseLibs.create", json!({"name": "工作"})).is_err());
    f.rpc(
        "phraseLibs.add",
        json!({"name": "工作", "code": "zzgs", "text": "公司", "weight": 2000}),
    )
    .unwrap();
    assert_eq!(f.texts("zzgs"), ["公司"]);

    let l = f.rpc("phraseLibs.list", json!({})).unwrap();
    assert_eq!(l[0]["name"], "工作");
    assert_eq!(
        (l[0]["entries"].as_u64(), l[0]["enabled"].as_bool()),
        (Some(1), Some(true))
    );

    f.rpc("phraseLibs.update", json!({"name": "工作", "code": "zzgs", "text": "公司", "newText": "公司地址", "weight": 1900}))
        .unwrap();
    assert_eq!(f.texts("zzgs"), ["公司地址"]);
    let e = f
        .rpc("phraseLibs.entries", json!({"name": "工作"}))
        .unwrap();
    assert_eq!(
        (e["total"].as_u64(), e["items"][0]["weight"].as_i64()),
        (Some(1), Some(1900))
    );

    f.rpc(
        "phraseLibs.setEntryEnabled",
        json!({"name": "工作", "code": "zzgs", "text": "公司地址", "enabled": false}),
    )
    .unwrap();
    assert!(f.texts("zzgs").is_empty());
    f.rpc(
        "phraseLibs.setEntryEnabled",
        json!({"name": "工作", "items": [{"code": "zzgs", "text": "公司地址"}], "enabled": true}),
    )
    .unwrap();
    f.rpc(
        "phraseLibs.setEnabled",
        json!({"name": "工作", "enabled": false}),
    )
    .unwrap();
    assert!(f.texts("zzgs").is_empty());
    f.rpc(
        "phraseLibs.setEnabled",
        json!({"name": "工作", "enabled": true}),
    )
    .unwrap();

    f.rpc(
        "phraseLibs.rename",
        json!({"name": "工作", "newName": "办公"}),
    )
    .unwrap();
    assert_eq!(f.texts("zzgs"), ["公司地址"]);
    f.rpc(
        "phraseLibs.remove",
        json!({"name": "办公", "code": "zzgs", "text": "公司地址"}),
    )
    .unwrap();
    assert!(f.texts("zzgs").is_empty());
    f.rpc("phraseLibs.delete", json!({"name": "办公"})).unwrap();
    assert_eq!(f.rpc("phraseLibs.list", json!({})).unwrap(), json!([]));
}

/// 条目列表：前缀 / 内容过滤、排序、分页，形同 `phrase.listUser`。
#[test]
fn entries_filter_sort_and_page() {
    let f = fx("page");
    f.rpc("phraseLibs.create", json!({"name": "库"})).unwrap();
    f.rpc(
        "phraseLibs.add",
        json!({"name": "库", "items": [
            {"code": "aa", "text": "甲", "weight": 1},
            {"code": "ab", "text": "乙", "weight": 3},
            {"code": "b", "text": "丙aa", "weight": 2},
        ]}),
    )
    .unwrap();
    let codes = |v: &Value| -> Vec<String> {
        v["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|i| i["code"].as_str().unwrap().to_string())
            .collect()
    };
    let by_w = f
        .rpc(
            "phraseLibs.entries",
            json!({"name": "库", "sortBy": "weight", "sortOrder": "desc"}),
        )
        .unwrap();
    assert_eq!(codes(&by_w), ["ab", "b", "aa"]);
    let q = f
        .rpc("phraseLibs.entries", json!({"name": "库", "prefix": "aa"}))
        .unwrap();
    assert_eq!(
        (q["total"].as_u64(), codes(&q)),
        (Some(2), vec!["aa".to_string(), "b".to_string()])
    );
    let page = f
        .rpc(
            "phraseLibs.entries",
            json!({"name": "库", "offset": 1, "limit": 1}),
        )
        .unwrap();
    assert_eq!(
        (page["total"].as_u64(), codes(&page)),
        (Some(3), vec!["ab".to_string()])
    );
    assert!(f.rpc("phraseLibs.entries", json!({"name": "无"})).is_err());
}

/// 分库「编辑文件」：按名字开始会话，手写的内容在「完成并加载」后进输入层。
#[test]
fn external_edit_of_a_lib_reaches_input_layer() {
    let f = fx("xedit");
    f.rpc("phraseLibs.create", json!({"name": "工作"})).unwrap();
    let v = f
        .rpc(
            "data.beginEdit",
            json!({"kind": "phrase_lib", "name": "工作"}),
        )
        .unwrap();
    assert_eq!(v["file"], "phrases/工作.phrases.dict.yaml");
    let path = v["path"].as_str().unwrap();
    let mut text = std::fs::read_to_string(path).unwrap();
    text.push_str("zzhw\t手写\t1000\t0\t1\n");
    std::fs::write(path, text).unwrap();
    assert!(f.texts("zzhw").is_empty(), "完成前不生效");
    let r = f.rpc("data.endEdit", json!({"path": v["file"]})).unwrap();
    assert_eq!(r, json!({"changed": true, "issues": []}));
    assert_eq!(f.texts("zzhw"), ["手写"]);
    for name in ["没有", "../x", "a/b"] {
        assert!(
            f.rpc(
                "data.beginEdit",
                json!({"kind": "phrase_lib", "name": name})
            )
            .is_err(),
            "{name}"
        );
    }
}

/// 整机备份带上分库与开关，还原后输入层立即生效。
#[test]
fn backup_restores_libs_into_input_layer() {
    let f = fx("backup");
    for name in ["工作", "停用的"] {
        f.rpc("phraseLibs.create", json!({"name": name})).unwrap();
        f.rpc(
            "phraseLibs.add",
            json!({"name": name, "code": "zzbk", "text": name, "weight": 2000}),
        )
        .unwrap();
    }
    f.rpc(
        "phraseLibs.setEnabled",
        json!({"name": "停用的", "enabled": false}),
    )
    .unwrap();
    assert_eq!(f.texts("zzbk"), ["工作"]);

    let pkg = f.dir.join("b.zip");
    let path = pkg.to_string_lossy().into_owned();
    f.rpc("backup.create", json!({ "path": path })).unwrap();
    for name in ["工作", "停用的"] {
        f.rpc("phraseLibs.delete", json!({"name": name})).unwrap();
    }
    assert!(f.texts("zzbk").is_empty());

    let r = f
        .rpc(
            "backup.restore",
            json!({ "path": path, "strategy": "merge", "sections": ["phrase"] }),
        )
        .unwrap();
    assert_eq!(f.texts("zzbk"), ["工作"], "{r}");
    let l = f.rpc("phraseLibs.list", json!({})).unwrap();
    assert_eq!(l.as_array().unwrap().len(), 2, "{l}");
}
