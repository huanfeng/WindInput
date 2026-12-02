use super::*;

fn market(id: &str, v: &str) -> Origin {
    Origin::Market {
        market_id: id.into(),
        version: v.into(),
        at: 1,
    }
}

#[test]
fn records_and_looks_up() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join(SOURCES_FILE);
    assert_eq!(lookup(&p, "theme", "a"), None);
    record(&p, "theme", "a", market("m1", "1.0")).unwrap();
    record(&p, "theme", "b", Origin::File { at: 2 }).unwrap();
    assert_eq!(lookup(&p, "theme", "a"), Some(market("m1", "1.0")));
    assert_eq!(lookup(&p, "theme", "b").map(|o| o.kind()), Some("file"));
    // 类别隔离：同 id 的方案不串。
    assert_eq!(lookup(&p, "scheme", "a"), None);
}

#[test]
fn reinstall_overwrites_origin() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join(SOURCES_FILE);
    record(&p, "theme", "a", market("m1", "1.0")).unwrap();
    record(&p, "theme", "a", Origin::File { at: 3 }).unwrap();
    assert_eq!(lookup(&p, "theme", "a"), Some(Origin::File { at: 3 }));
}

#[test]
fn forget_removes_only_that_entry() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join(SOURCES_FILE);
    record(&p, "theme", "a", market("m1", "1.0")).unwrap();
    record(&p, "theme", "b", market("m2", "2.0")).unwrap();
    forget(&p, "theme", "a").unwrap();
    assert_eq!(lookup(&p, "theme", "a"), None);
    assert!(lookup(&p, "theme", "b").is_some());
    // 没记录时不报错也不建文件。
    let q = d.path().join("none.json");
    forget(&q, "theme", "x").unwrap();
    assert!(!q.exists());
}

#[test]
fn corrupt_file_is_treated_as_empty() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join(SOURCES_FILE);
    std::fs::write(&p, b"{not json").unwrap();
    assert_eq!(lookup(&p, "theme", "a"), None);
    record(&p, "theme", "a", Origin::File { at: 1 }).unwrap();
    assert!(lookup(&p, "theme", "a").is_some());
}
