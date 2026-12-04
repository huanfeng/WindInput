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

/// 数据目录带两个随包组：`datetime`（文件头默认关、在 wubi86 不生效）与 `symbols`。
fn fx(tag: &str) -> Fx {
    let dir = std::env::temp_dir().join(format!("wind_wdpg_{tag}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let phrases = dir.join("data/phrases");
    std::fs::create_dir_all(&phrases).unwrap();
    std::fs::write(
        phrases.join("datetime.phrases.toml"),
        "name = \"日期时间\"\nenabled = false\noff_schemas = [\"wubi86\"]\n\n\
         [[phrases]]\ncode = \"zzdt\"\ntext = \"日期\"\n",
    )
    .unwrap();
    std::fs::write(
        phrases.join("symbols.phrases.toml"),
        "[[phrases]]\ncode = \"zzsy\"\ntext = \"符号\"\n",
    )
    .unwrap();
    std::fs::write(
        phrases.join("other.phrases.toml"),
        "[[phrases]]\ncode = \"zzot\"\ntext = \"别处\"\nplatform = \"no-such-platform\"\n",
    )
    .unwrap();
    let store = Arc::new(Store::open(dir.join("u.redb")).unwrap());
    let c = Coordinator::new_headless_with_store(Config::default(), Some(&dir.join("data")), store);
    Fx { dir, c }
}

fn item(list: &Value, id: &str) -> Value {
    list.as_array()
        .unwrap()
        .iter()
        .find(|v| v["id"] == id)
        .cloned()
        .unwrap_or_else(|| panic!("没有 {id}：{list}"))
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
        .rpc("phraseGroups.preview", json!({"content": SET}))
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
            .phrase_groups()
            .iter()
            .all(|g| g.layer == wind_store::phrase_groups::GroupLayer::Builtin),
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
        .rpc("phraseGroups.preview", json!({"content": many}))
        .unwrap();
    assert_eq!(
        (
            r["effects"].as_i64(),
            r["examples"].as_array().unwrap().len()
        ),
        (Some(8), 5)
    );
    assert!(
        f.rpc("phraseGroups.preview", json!({"content": "[[phrases]\n"}))
            .is_err()
    );
    assert!(
        f.rpc("phraseGroups.preview", json!({"content": "name = \"x\"\n"}))
            .is_err()
    );
}

#[test]
fn import_list_toggle_update_delete_round_trip() {
    let f = fx("flow");
    let r = f
        .rpc(
            "phraseGroups.import",
            json!({"name": "工具集", "content": SET, "enable": false,
                   "origin": {"kind": "market", "marketId": "m1", "version": "1", "url": "u"}}),
        )
        .unwrap();
    assert_eq!(
        (r["id"].as_str(), r["entries"].as_i64()),
        (Some("工具集"), Some(4))
    );
    assert!(f.c.debug_phrase_texts("zzw1").is_empty(), "未启用不生效");

    let l = f.rpc("phraseGroups.list", json!({})).unwrap();
    let it = &item(&l, "工具集");
    assert_eq!(it["label"], "工具集");
    assert_eq!(it["layer"], "user");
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
    assert_eq!(it["file"], "phrases/工具集.phrases.toml");

    f.rpc(
        "phraseGroups.setEnabled",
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
            "phraseGroups.update",
            json!({"id": "工具集", "content": new, "origin": {"kind": "market", "marketId": "m1", "version": "2"}}),
        )
        .unwrap();
    assert_eq!(r["entries"], 1);
    assert_eq!(f.c.debug_phrase_texts("zzw1"), ["新文字"]);
    let l = f.rpc("phraseGroups.list", json!({})).unwrap();
    let it = item(&l, "工具集");
    assert_eq!(
        (it["enabled"].as_bool(), it["label"].as_str()),
        (Some(true), Some("工具集"))
    );
    assert_eq!(it["origin"]["version"], "2");

    f.rpc("phraseGroups.delete", json!({"id": "工具集"}))
        .unwrap();
    assert!(f.c.debug_phrase_texts("zzw1").is_empty());
    let l = f.rpc("phraseGroups.list", json!({})).unwrap();
    assert_eq!(l.as_array().unwrap().len(), 2, "只剩随包两组：{l}");
}

#[test]
fn import_derives_id_and_rejects_bad_input() {
    let f = fx("id");
    let r = f
        .rpc(
            "phraseGroups.import",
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
        f.rpc(
            "phraseGroups.import",
            json!({"name": "///", "content": SET})
        )
        .is_err()
    );
    assert!(
        f.rpc(
            "phraseGroups.import",
            json!({"name": "abc", "content": SET})
        )
        .is_err(),
        "重名"
    );
    assert!(
        f.rpc(
            "phraseGroups.import",
            json!({"name": "e", "content": "name = \"x\"\n"})
        )
        .is_err()
    );
    assert!(
        f.rpc("phraseGroups.update", json!({"id": "abc", "content": SET}))
            .is_err(),
        "缺 origin"
    );
}

#[test]
fn update_refuses_local_group() {
    let f = fx("upd_guard");
    f.rpc(
        "phraseGroups.import",
        json!({"id": "loc", "name": "loc", "content": SET}),
    )
    .unwrap();
    let o = json!({"kind": "market", "marketId": "loc", "version": "2", "url": ""});
    assert!(
        f.rpc(
            "phraseGroups.update",
            json!({"id": "loc", "content": SET, "origin": o})
        )
        .is_err()
    );
}

/// 在线更新只认装自同一市场条目的用户层组：换了市场条目、随包组都拒绝。
#[test]
fn update_requires_same_market_entry() {
    let f = fx("upd_market");
    let o = |m: &str| json!({"kind": "market", "marketId": m, "version": "2", "url": ""});
    f.rpc(
        "phraseGroups.import",
        json!({"id": "mk", "name": "mk", "content": SET, "origin": o("m1")}),
    )
    .unwrap();
    assert!(
        f.rpc(
            "phraseGroups.update",
            json!({"id": "mk", "content": SET, "origin": o("m2")})
        )
        .is_err(),
        "另一个市场条目"
    );
    assert!(
        f.rpc(
            "phraseGroups.update",
            json!({"id": "symbols", "content": SET, "origin": o("m1")})
        )
        .is_err(),
        "随包组"
    );
    assert!(
        f.rpc(
            "phraseGroups.update",
            json!({"id": "mk", "content": SET, "origin": o("m1")})
        )
        .is_ok()
    );
}

/// 列表字段：随包组的层、文件头默认与生效值；同 id 安装到用户层后标遮蔽，删掉即恢复随包。
#[test]
fn list_reports_layers_defaults_and_shadowing() {
    let f = fx("list");
    let l = f.rpc("phraseGroups.list", json!({})).unwrap();
    let dt = item(&l, "datetime");
    assert_eq!(dt["layer"], "builtin");
    assert_eq!(dt["label"], "日期时间");
    assert_eq!(
        (dt["enabled"].as_bool(), dt["defaultEnabled"].as_bool()),
        (Some(false), Some(false))
    );
    assert_eq!(dt["offSchemas"], json!(["wubi86"]));
    assert_eq!(dt["defaultOffSchemas"], json!(["wubi86"]));
    assert_eq!(item(&l, "symbols")["label"], "symbols", "无 name 用 id");
    assert!(
        l.as_array().unwrap().iter().all(|v| v["id"] != "other"),
        "本平台没有条目的随包组不列"
    );

    f.rpc(
        "phraseGroups.import",
        json!({"id": "symbols", "name": "", "content": SET}),
    )
    .unwrap();
    let l = f.rpc("phraseGroups.list", json!({})).unwrap();
    let s = item(&l, "symbols");
    assert_eq!(
        (s["layer"].as_str(), s["shadowsBuiltin"].as_bool()),
        (Some("user"), Some(true))
    );
    assert!(f.c.debug_phrase_texts("zzsy").is_empty(), "随包被遮蔽");
    f.rpc("phraseGroups.delete", json!({"id": "symbols"}))
        .unwrap();
    assert_eq!(f.c.debug_phrase_texts("zzsy"), ["符号"]);
    assert!(
        f.rpc("phraseGroups.delete", json!({"id": "datetime"}))
            .is_err(),
        "随包组删不掉"
    );
}

/// 开关、范围、恢复默认：写进登记并即时生效到短语层；恢复默认回到文件头。
#[test]
fn set_enabled_scope_and_reset() {
    let f = fx("switch");
    assert!(f.c.debug_phrase_texts("zzdt").is_empty(), "文件头默认关");
    f.rpc(
        "phraseGroups.setEnabled",
        json!({"id": "datetime", "enabled": true}),
    )
    .unwrap();
    assert_eq!(f.c.debug_phrase_texts("zzdt"), ["日期"]);

    let active = f.c.engine_mgr().active_schema_id();
    f.rpc(
        "phraseGroups.setScope",
        json!({"id": "symbols", "offSchemas": [active]}),
    )
    .unwrap();
    assert!(!f.c.debug_phrase_owns_code("zzsy"), "当前方案不生效");
    let l = f.rpc("phraseGroups.list", json!({})).unwrap();
    assert_eq!(item(&l, "symbols")["offSchemas"], json!([active]));
    assert!(
        f.rpc(
            "phraseGroups.setScope",
            json!({"id": "symbols", "offSchemas": [1]})
        )
        .is_err()
    );

    f.rpc("phraseGroups.reset", json!({"id": "symbols"}))
        .unwrap();
    f.rpc("phraseGroups.reset", json!({"id": "datetime"}))
        .unwrap();
    assert!(f.c.debug_phrase_owns_code("zzsy"));
    assert!(f.c.debug_phrase_texts("zzdt").is_empty());
    assert!(
        f.rpc(
            "phraseGroups.setEnabled",
            json!({"id": "nope", "enabled": true})
        )
        .is_err()
    );
}

/// 短语列表的系统条目带所属组，供界面按组筛选；用户短语为空串。
#[test]
fn phrase_lists_carry_group() {
    let f = fx("group_field");
    f.rpc("phrase.add", json!({"code": "zzme", "text": "我的"}))
        .unwrap();
    let sys = f.rpc("phrase.listSystem", json!({})).unwrap();
    let sy = sys
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["code"] == "zzsy")
        .unwrap();
    assert_eq!(sy["group"], "symbols");
    let all = f.rpc("phrase.list", json!({})).unwrap();
    let me = all
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["code"] == "zzme")
        .unwrap();
    assert_eq!(me["group"], "");
}
