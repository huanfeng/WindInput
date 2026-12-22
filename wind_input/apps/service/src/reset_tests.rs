use super::{include_sync, is_inside, run_reset, run_restore};
use serde_json::{Value, json};
use std::cell::RefCell;

/// 跑一次编排，记下各步的先后；`fail` 指定哪一步失败。
fn run(
    params: Value,
    user_dir: &std::path::Path,
    fail: &str,
) -> (Vec<String>, Result<Value, String>) {
    let log = RefCell::new(Vec::new());
    let step = |name: &str, detail: &Value| {
        log.borrow_mut().push(format!("{name} {detail}"));
        if name == fail {
            Err(format!("{name} 坏了"))
        } else {
            Ok(())
        }
    };
    let r = run_reset(
        &params,
        Some(user_dir),
        |p| {
            step("backup", p).map_err(anyhow::Error::msg)?;
            Ok(json!({ "manifest": {} }))
        },
        || step("sync", &Value::Null).map(|()| true),
        |p, _| {
            step("apply", p).map_err(anyhow::Error::msg)?;
            Ok(json!({ "removed": ["a"], "skipped": [] }))
        },
    );
    (log.into_inner(), r.map_err(|e| format!("{e:#}")))
}

/// 顺序：完整备份 → 断开同步 → 清数据；备份或断开失败时后面的都不做。
#[test]
fn reset_backs_up_and_detaches_sync_before_touching_data() {
    let t = tempfile::tempdir().unwrap();
    let user = t.path().join("user");
    let path = t.path().join("b.zip").to_string_lossy().into_owned();
    let p = json!({ "path": path, "sections": ["themes"] });

    let (log, r) = run(p.clone(), &user, "");
    assert_eq!(log.len(), 3);
    let backup: Value = serde_json::from_str(log[0].strip_prefix("backup ").unwrap()).unwrap();
    for k in ["includeStats", "includeState", "verify"] {
        assert_eq!(backup[k], json!(true), "备份须完整且校验过：{k}");
    }
    assert!(backup.get("sections").is_none() && backup.get("includeSync").is_none());
    assert_eq!(log[1], "sync null");
    let apply: Value = serde_json::from_str(log[2].strip_prefix("apply ").unwrap()).unwrap();
    assert_eq!(apply, p);
    let r = r.unwrap();
    assert_eq!(
        (&r["path"], &r["syncCleared"]),
        (&json!(path), &json!(true))
    );

    let (log, r) = run(p.clone(), &user, "backup");
    assert_eq!(log.len(), 1, "{log:?}");
    assert!(r.unwrap_err().contains("未重置任何内容"));
    let (log, r) = run(p, &user, "sync");
    assert_eq!(log.len(), 2, "{log:?}");
    let e = r.unwrap_err();
    assert!(
        e.contains("未重置任何内容") && e.contains("sync 坏了"),
        "{e}"
    );
}

/// 参数不对时连备份都不做；范围写错不能退化成「全部」。
#[test]
fn reset_rejects_bad_parameters_up_front() {
    let t = tempfile::tempdir().unwrap();
    let user = t.path().join("user");
    std::fs::create_dir_all(user.join("sub")).unwrap();
    let ok = t.path().join("b.zip");
    for p in [
        json!({}),
        json!({ "path": "" }),
        json!({ "path": user.join("b.zip") }),
        json!({ "path": user.join("sub/b.zip") }),
        json!({ "path": ok, "sections": [] }),
        json!({ "path": ok, "sections": "themes" }),
        json!({ "path": ok, "sections": ["theme"] }),
        json!({ "path": ok, "sections": [1] }),
    ] {
        let (log, r) = run(p.clone(), &user, "");
        assert!(r.is_err() && log.is_empty(), "{p}");
    }
    let (log, r) = run(json!({ "path": ok }), &user, "");
    assert!(r.is_ok());
    assert!(!log[2].contains("sections"), "缺省为全部");
}

#[test]
fn is_inside_compares_real_directories() {
    let t = tempfile::tempdir().unwrap();
    let user = t.path().join("user");
    std::fs::create_dir_all(&user).unwrap();
    assert!(is_inside(&user.join("x/y.zip"), &user));
    assert!(is_inside(&t.path().join("user/../user/y.zip"), &user));
    assert!(!is_inside(&t.path().join("user2/y.zip"), &user));
}

/// 同步配置带不带由用户定，选项与口令只交给备份那一步。
#[test]
fn reset_passes_sync_choice_to_the_backup_only() {
    let t = tempfile::tempdir().unwrap();
    let p = json!({
        "path": t.path().join("b.zip"), "includeSync": true, "syncPassphrase": "12345678",
    });
    let (log, r) = run(p, &t.path().join("user"), "");
    assert!(log[0].contains("includeSync") && log[0].contains("12345678"));
    assert!(!log[2].contains("12345678"));
    assert!(!r.unwrap().to_string().contains("12345678"));
}

/// 还原：先导入同步配置，失败就不动数据；没选则根本不碰同步。
#[test]
fn restore_imports_sync_before_touching_data() {
    let files = || Ok(json!({ "restored": ["a"] }));
    let c = json!({});
    let r = run_restore(None, |_| panic!("没选"), files).unwrap();
    assert!(r.get("syncRestored").is_none());
    let r = run_restore(Some(&c), |_| Ok(Some("w".into())), files).unwrap();
    assert_eq!(
        (&r["syncRestored"], &r["syncWarning"]),
        (&json!(true), &json!("w"))
    );
    let e = run_restore(Some(&c), |_| Err("口令不对".into()), || panic!("不该还原")).unwrap_err();
    assert!(format!("{e:#}").contains("口令不对"));

    assert!(!include_sync(&json!({})).unwrap());
    assert!(include_sync(&json!({ "includeSync": true })).unwrap());
    assert!(include_sync(&json!({ "includeSync": "true" })).is_err());
}
