use super::{is_inside, run_reset};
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
    assert!(backup.get("sections").is_none());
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
