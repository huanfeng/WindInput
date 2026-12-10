use super::*;

const DAY: u64 = 24 * 3600 * 1000;
const NOW: u64 = 1_000 * DAY;

fn rec(id: &str, ts: u64) -> TransferRecord {
    TransferRecord {
        id: id.into(),
        dir: Direction::In,
        peer: "dev-1".into(),
        name: format!("{id}.png"),
        size: 42,
        ts,
        state: TransferState::Done,
        path: format!("/recv/{id}.png"),
    }
}

fn log_in(d: &tempfile::TempDir) -> (TransferLog, std::path::PathBuf) {
    let p = d.path().join("sub").join("transfers.jsonl");
    (TransferLog::open(p.clone()), p)
}

#[test]
fn append_then_list_newest_first() {
    let d = tempfile::tempdir().unwrap();
    let (log, _) = log_in(&d);
    assert!(log.list(NOW).is_empty());
    log.append(&rec("a", NOW - 3)).unwrap();
    log.append(&rec("b", NOW - 1)).unwrap();
    log.append(&rec("c", NOW - 2)).unwrap();
    let ids: Vec<_> = log.list(NOW).into_iter().map(|r| r.id).collect();
    assert_eq!(ids, ["b", "c", "a"]);
    assert_eq!(log.list(NOW)[0], rec("b", NOW - 1));
}

#[test]
fn wire_format_is_lowercase_jsonl() {
    let d = tempfile::tempdir().unwrap();
    let (log, p) = log_in(&d);
    let mut r = rec("a", 5);
    r.dir = Direction::Out;
    r.state = TransferState::Cancelled;
    log.append(&r).unwrap();
    let text = std::fs::read_to_string(p).unwrap();
    assert!(text.ends_with('\n'));
    let v: serde_json::Value = serde_json::from_str(text.trim()).unwrap();
    assert_eq!(v["dir"], "out");
    assert_eq!(v["state"], "cancelled");
    for k in ["id", "dir", "peer", "name", "size", "ts", "state", "path"] {
        assert!(v.get(k).is_some(), "{k}");
    }
}

#[test]
fn corrupt_lines_are_skipped() {
    let d = tempfile::tempdir().unwrap();
    let (log, p) = log_in(&d);
    log.append(&rec("a", NOW - 2)).unwrap();
    // 半截行（崩溃时写了一半），没有换行
    let mut f = std::fs::OpenOptions::new().append(true).open(&p).unwrap();
    std::io::Write::write_all(&mut f, b"{\"id\":\"half").unwrap();
    drop(f);
    log.append(&rec("b", NOW - 1)).unwrap();
    std::fs::write(&p, std::fs::read_to_string(&p).unwrap() + "garbage\n\n{}\n").unwrap();
    let ids: Vec<_> = log.list(NOW).into_iter().map(|r| r.id).collect();
    assert_eq!(ids, ["b", "a"]);
}

#[test]
fn list_caps_at_200() {
    let d = tempfile::tempdir().unwrap();
    let (log, _) = log_in(&d);
    for i in 0..201u64 {
        log.append(&rec(&format!("r{i}"), NOW - 1000 + i)).unwrap();
    }
    let l = log.list(NOW);
    assert_eq!(l.len(), MAX_RECORDS);
    assert_eq!(l[0].id, "r200");
    assert_eq!(l[199].id, "r1");
}

#[test]
fn old_records_are_dropped() {
    let d = tempfile::tempdir().unwrap();
    let (log, _) = log_in(&d);
    log.append(&rec("old", NOW - 100 * DAY)).unwrap();
    log.append(&rec("edge", NOW - 90 * DAY)).unwrap();
    log.append(&rec("new", NOW - DAY)).unwrap();
    let ids: Vec<_> = log.list(NOW).into_iter().map(|r| r.id).collect();
    assert_eq!(ids, ["new", "edge"]);
}

#[test]
fn same_id_keeps_latest_line() {
    let d = tempfile::tempdir().unwrap();
    let (log, _) = log_in(&d);
    let mut r = rec("a", NOW - 5);
    r.state = TransferState::Active;
    log.append(&r).unwrap();
    log.append(&rec("b", NOW - 4)).unwrap();
    r.state = TransferState::Failed;
    log.append(&r).unwrap();
    let l = log.list(NOW);
    assert_eq!(l.len(), 2);
    let a = l.iter().find(|x| x.id == "a").unwrap();
    assert_eq!(a.state, TransferState::Failed);
}

#[test]
fn compact_keeps_only_valid_entries() {
    let d = tempfile::tempdir().unwrap();
    let (log, p) = log_in(&d);
    log.append(&rec("old", NOW - 100 * DAY)).unwrap();
    for i in 0..205u64 {
        log.append(&rec(&format!("r{i}"), NOW - 1000 + i)).unwrap();
    }
    std::fs::write(&p, std::fs::read_to_string(&p).unwrap() + "junk\n").unwrap();
    let before = log.list(NOW);
    log.compact(NOW).unwrap();
    let text = std::fs::read_to_string(&p).unwrap();
    assert_eq!(text.lines().count(), before.len());
    assert_eq!(log.list(NOW), before);
    // 目录里不留临时文件
    let n = std::fs::read_dir(p.parent().unwrap()).unwrap().count();
    assert_eq!(n, 1);
    // 压缩后还能继续追加
    log.append(&rec("z", NOW)).unwrap();
    assert_eq!(log.list(NOW)[0].id, "z");
}

#[test]
fn compact_missing_file_is_ok() {
    let d = tempfile::tempdir().unwrap();
    let (log, _) = log_in(&d);
    log.compact(NOW).unwrap();
    assert!(log.list(NOW).is_empty());
}

#[test]
fn shared_returns_one_instance_per_path() {
    let d = tempfile::tempdir().unwrap();
    let a = TransferLog::shared(d.path().join("t.jsonl"));
    let b = TransferLog::shared(d.path().join("t.jsonl"));
    let c = TransferLog::shared(d.path().join("u.jsonl"));
    assert!(std::sync::Arc::ptr_eq(&a, &b));
    assert!(!std::sync::Arc::ptr_eq(&a, &c));
}

#[test]
fn clear_ended_keeps_pending_and_active() {
    let d = tempfile::tempdir().unwrap();
    let (log, _) = log_in(&d);
    assert_eq!(log.clear_ended(NOW).unwrap(), 0);
    let with = |id: &str, ts: u64, state| TransferRecord {
        state,
        ..rec(id, ts)
    };
    log.append(&with("a", NOW - 6, TransferState::Done))
        .unwrap();
    log.append(&with("b", NOW - 5, TransferState::Pending))
        .unwrap();
    log.append(&with("c", NOW - 4, TransferState::Active))
        .unwrap();
    log.append(&with("d", NOW - 3, TransferState::Rejected))
        .unwrap();
    log.append(&with("e", NOW - 2, TransferState::Cancelled))
        .unwrap();
    log.append(&with("f", NOW - 1, TransferState::Failed))
        .unwrap();
    // 末行为准：b 先待确认后完成，算已结束
    log.append(&with("g", NOW - 7, TransferState::Pending))
        .unwrap();
    log.append(&with("b", NOW - 5, TransferState::Done))
        .unwrap();
    // 过期的与损坏的行一并去掉，但不计入条数
    log.append(&with("old", NOW - MAX_AGE_MS - 1, TransferState::Done))
        .unwrap();
    {
        use std::io::Write;
        let mut f = std::fs::OpenOptions::new()
            .append(true)
            .open(&log.path)
            .unwrap();
        f.write_all(b"{broken\n").unwrap();
    }
    assert_eq!(log.clear_ended(NOW).unwrap(), 5);
    let raw = std::fs::read_to_string(&log.path).unwrap();
    assert!(!raw.contains("old") && !raw.contains("broken"), "{raw}");
    let ids: Vec<_> = log.list(NOW).into_iter().map(|r| r.id).collect();
    assert_eq!(ids, ["c", "g"]);
    // 之后照常追加
    log.append(&with("h", NOW, TransferState::Done)).unwrap();
    assert_eq!(log.list(NOW).len(), 3);
}
