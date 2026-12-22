use serde_json::json;
use std::{
    fs,
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};
use wind_config::Config;
use wind_coordinator::Coordinator;
use wind_webdata::WebDataRpc;

// 独立测试进程，避免与其他用例共用 Config 的路径缓存。
// 只编辑用户层文件，导入保留原文；启用状态下重建同名表与等长换位都要立即生效。
#[test]
fn import_and_export_user_table() -> anyhow::Result<()> {
    let root = std::env::temp_dir().join(format!(
        "wind-emoji-editor-{}-{}",
        std::process::id(),
        SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos()
    ));
    fs::create_dir(&root)?;
    fs::create_dir(root.join("data"))?;
    fs::create_dir(root.join("userdata"))?;
    fs::write(root.join("portable_mode"), "")?;
    fs::create_dir_all(root.join("data_custom/emoji"))?;
    fs::write(
        root.join("data_custom/custom.toml"),
        "[custom]\nid = 'test'\nname = '定制版'\nversion = '1.0'\nbase_version = '0.9.30'\n",
    )?;
    // SAFETY: 本测试二进制仅此用例，尚未创建后台线程或初始化路径。
    unsafe {
        std::env::set_var("WIND_INSTALL_ROOT", &root);
    }
    assert_eq!(Config::user_config_dir(), Some(root.join("userdata")));
    let store = Arc::new(wind_store::Store::open(root.join("test.redb"))?);
    let mut cfg = Config::default();
    cfg.input.emoji.enabled = true;
    cfg.input.emoji.modules.insert("激活表".to_string(), true);
    let coord = Coordinator::new_headless_with_store(cfg, Some(&root.join("data")), store);
    let call = |m: &str, p: serde_json::Value| coord.web_data_rpc(m, &p);
    // 附加模块保留各层清单，编辑器只允许用户目录中实际存在的普通文件。
    fs::create_dir_all(root.join("data/emoji"))?;
    fs::write(root.join("data/emoji/随附.txt"), "测试\tA\n")?;
    fs::write(root.join("data_custom/emoji/定制.txt"), "测试\tB\n")?;
    let module = |id: &str| -> anyhow::Result<serde_json::Value> {
        let all = call("emoji.modules", json!({}))?;
        Ok(all["modules"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["id"] == id)
            .unwrap_or_else(|| panic!("missing {id}"))
            .clone())
    };
    for id in ["随附", "定制"] {
        let item = module(id)?;
        assert_eq!(item["user"], true);
        assert_eq!(item["editable"], false);
        let t = call("emoji.readTable", json!({"id":id}))?;
        assert_eq!(t["readonly"], true);
        assert!(t.get("revision").is_none(), "只读表不给版本");
        assert_eq!(t["items"].as_array().unwrap().len(), 1);
        let del = json!({"id":id});
        assert!(call("emoji.deleteTable", del).is_err(), "只能删用户表");
    }
    // 系统词表：同一份文件按分组拆开；rime-emoji 的两张也列出。
    fs::write(
        root.join("data/emoji/frost_others.txt"),
        "----------偏旁部首\t----------\n提手旁\t扌\n----------希腊字母\t----------\n阿尔法\tα Α\n贝塔\tβ\n",
    )?;
    fs::write(root.join("data/emoji/emoji_word.txt"), "开心\t开心 😄\n")?;
    let table = |id: &str| -> anyhow::Result<serde_json::Value> {
        let all = call("emoji.tables", json!({}))?;
        assert_eq!(all["enabled"], true);
        let hit = all["tables"]
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["id"] == id);
        Ok(hit.unwrap_or_else(|| panic!("missing {id}")).clone())
    };
    assert_eq!(table("frost_radicals")?["count"], 1);
    assert_eq!(table("frost_greek")?["count"], 2);
    assert_eq!(table("frost_greek")?["editable"], false);
    assert_eq!(table("frost_greek")?["enabled"], false);
    let word = table("emoji_word")?;
    assert_eq!((&word["count"], &word["fixed"]), (&json!(1), &json!(true)));
    assert_eq!(table("emoji_category")?["broken"], true, "文件缺失");
    let greek = call("emoji.readTable", json!({"id":"frost_greek"}))?;
    assert_eq!(greek["items"].as_array().unwrap().len(), 2);
    assert_eq!(greek["readonly"], true);
    assert_eq!(
        call("emoji.readTable", json!({"id":"emoji_word"}))?["items"][0]["symbols"],
        "😄"
    );
    fs::create_dir_all(root.join("userdata/emoji"))?;
    fs::write(root.join("userdata/emoji/定制.txt"), "测试\tC\n")?;
    assert_eq!(module("定制")?["editable"], true);
    assert_eq!(
        call("emoji.readTable", json!({"id":"定制"}))?["items"][0]["symbols"],
        "C"
    );
    assert_eq!(
        fs::read_to_string(root.join("data_custom/emoji/定制.txt"))?,
        "测试\tB\n"
    );
    let raw = "\u{feff}# keep\r\n灵感\t💡 ✨\r\n家庭\t👨‍👩‍👧‍👦 1️⃣";
    let id = "我的符号";
    let preview = call(
        "emoji.createTable",
        json!({"id":id,"text":raw,"preview":true}),
    )?;
    assert_eq!(preview["count"], 2);
    assert_eq!(preview["moduleEnabled"], false);
    assert_eq!(preview["reloaded"], false);
    assert!(call("emoji.readTable", json!({"id":id})).is_err());
    call("emoji.createTable", json!({"id":id,"text":raw}))?;
    let loaded = call("emoji.readTable", json!({"id":id}))?;
    assert_eq!(loaded["enabled"], false);
    assert_eq!(loaded["items"].as_array().unwrap().len(), 2);
    let out = call(
        "emoji.exportTable",
        json!({"id":id,"revision":loaded["revision"]}),
    )?;
    assert_eq!(out["text"], raw);
    let create = |name: &str| call("emoji.createTable", json!({"id":name}));
    for invalid in [
        "",
        "../escape",
        r"a\b",
        "AUX",
        "frost_emoji",
        "frost_month",
        "emoji_category",
        "重复.txt",
    ] {
        assert!(create(invalid).is_err(), "{invalid}");
    }
    for bad in [
        "# nothing",
        "词条 ❌",
        "# line\n词条\tA\n词条\tB",
        "词条\tA\tB",
        "一\t一",
    ] {
        assert!(call("emoji.createTable", json!({"id":"错误表","text":bad})).is_err());
        assert!(call("emoji.readTable", json!({"id":"错误表"})).is_err());
    }
    assert!(create(id).is_err());
    let blank = create("备用")?;
    let first = call(
        "emoji.saveEntry",
        json!({"id":"备用","revision":blank["revision"],"original":"","word":"天气","symbols":"🌧️ ⛅"}),
    )?;
    assert_eq!(first["enabled"], false);
    assert!(
        call(
            "emoji.exportTable",
            json!({"id":"备用","revision":blank["revision"]})
        )
        .is_err()
    );
    assert_eq!(
        call(
            "emoji.exportTable",
            json!({"id":id,"revision":loaded["revision"]})
        )?["text"],
        raw
    );
    // 已启用表的等长换位须直接更新实际索引，并拒绝旧窗口写入。
    let active = "激活表";
    let preview = call(
        "emoji.createTable",
        json!({"id":active,"text":"测试\t🔎 📝\n","preview":true}),
    )?;
    assert_eq!(preview["moduleEnabled"], true);
    assert_eq!(preview["reloaded"], false);
    assert!(coord.debug_emoji_lookup("测试").is_none());
    let original = call(
        "emoji.createTable",
        json!({"id":active,"text":"测试\t🔎 📝\n"}),
    )?;
    assert_eq!(
        call("emoji.readTable", json!({"id":active}))?["moduleEnabled"],
        true,
        "重建同名表保留已配置的开关"
    );
    assert_eq!(coord.debug_emoji_lookup("测试").as_deref(), Some("🔎 📝"));
    assert_eq!(original["reloaded"], true, "沿用已启用的开关时导入后即生效");
    let args = json!({"id":active,"revision":original["revision"],"original":"测试","word":"测试","symbols":"📝 🔎"});
    assert_eq!(call("emoji.saveEntry", args.clone())?["reloaded"], true);
    assert_eq!(coord.debug_emoji_lookup("测试").as_deref(), Some("📝 🔎"));
    assert!(call("emoji.saveEntry", args).is_err());

    // 删除与编辑共用版本检查。删掉最后一条后，文件保留，旧索引不再返回符号。
    let delete = |id: &str, revision: &serde_json::Value, word: &str| {
        call(
            "emoji.deleteEntry",
            json!({"id":id,"revision":revision,"word":word}),
        )
    };
    assert!(delete(active, &original["revision"], "测试").is_err());
    assert_eq!(coord.debug_emoji_lookup("测试").as_deref(), Some("📝 🔎"));
    let latest = call("emoji.readTable", json!({"id":active}))?;
    let deleted = delete(active, &latest["revision"], "测试")?;
    assert!(coord.debug_emoji_lookup("测试").is_none());
    let empty = call("emoji.readTable", json!({"id":active}))?;
    assert_eq!(empty["items"], json!([]));
    assert_eq!(empty["revision"], deleted["revision"]);
    assert_eq!(deleted["empty"], true);
    assert!(delete(active, &deleted["revision"], "测试").is_err());

    // 空表可继续编辑。删除其中一项时，另一项仍可立即查到。
    let add = |revision: &serde_json::Value, word: &str| {
        call(
            "emoji.saveEntry",
            json!({"id":active,"revision":revision,
              "original":"","word":word,"symbols":"⭐"}),
        )
    };
    let one = add(&deleted["revision"], "甲词")?;
    let two = add(&one["revision"], "乙词")?;
    let remaining = delete(active, &two["revision"], "甲词")?;
    assert_eq!(remaining["reloaded"], true);
    assert!(coord.debug_emoji_lookup("甲词").is_none());
    assert_eq!(coord.debug_emoji_lookup("乙词").as_deref(), Some("⭐"));

    // 删除整张表：版本要对得上；删掉后索引立即卸下，开关留着供重建沿用。
    let gone = |id: &str, rev: serde_json::Value| {
        call("emoji.deleteTable", json!({"id":id,"revision":rev}))
    };
    let path = root.join("userdata/emoji/激活表.txt");
    assert!(gone(active, json!("旧版本")).is_err());
    assert!(gone(active, json!(null)).is_err());
    assert!(path.exists());
    gone(active, remaining["revision"].clone())?;
    assert!(!path.exists());
    assert!(coord.debug_emoji_lookup("乙词").is_none());
    assert!(call("emoji.readTable", json!({"id":active})).is_err());
    // 读不出内容的坏文件拿不到版本，也要删得掉。
    let bad = root.join("userdata/emoji/坏表.txt");
    fs::write(&bad, [0xff, 0xfe, 0x00])?;
    assert_eq!(table("坏表")?["broken"], true);
    gone("坏表", json!(null))?;
    assert!(!bad.exists());

    // 外部合并产生多行同键时，整份拒写，原文保持不变。
    let path = root.join("userdata/emoji/备用.txt");
    let duplicate = "# 注释\r\n天气\t☀️\r\n天气\t⛅";
    fs::write(&path, duplicate)?;
    let table = call("emoji.readTable", json!({"id":"备用"}))?;
    assert!(delete("备用", &table["revision"], "天气").is_err());
    assert_eq!(fs::read_to_string(path)?, duplicate);
    Ok(())
}
