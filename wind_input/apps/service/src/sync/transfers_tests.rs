use super::*;
use wind_sync_ipc::TransferKind;

fn pending(id: &str, risky: bool) -> FromSync {
    FromSync::TransferPending {
        id: id.into(),
        from_name: "手机".into(),
        from_key: "dev-phone".into(),
        name: format!("{id}.zip"),
        size: 30 << 20,
        kind: TransferKind::File,
        expires_at_ms: 1_000,
        risky,
    }
}

fn state(id: &str, st: TransferState, reason: Option<&str>) -> FromSync {
    FromSync::TransferState {
        id: id.into(),
        state: st,
        reason: reason.map(Into::into),
        name: format!("{id}.bin"),
        size: 100,
        peer: "电脑".into(),
        dir: Direction::In,
    }
}

fn progress(id: &str, done: u64) -> FromSync {
    FromSync::TransferProgress {
        id: id.into(),
        done,
        total: 100,
        dir: Direction::In,
    }
}

fn ids(b: &TransferBoard, now: Instant) -> Vec<String> {
    b.items(now).into_iter().map(|i| i.id).collect()
}

#[test]
fn newest_first_and_updates_keep_position() {
    let t = Instant::now();
    let mut b = TransferBoard::default();
    assert!(b.apply(1, &pending("a", false), t));
    assert!(b.apply(1, &state("b", TransferState::Active, None), t));
    assert!(b.apply(1, &state("c", TransferState::Pending, None), t));
    assert_eq!(ids(&b, t), ["c", "b", "a"]);
    // a 被接受、进入传输：位置不变，字段更新
    assert!(b.apply(1, &state("a", TransferState::Active, None), t));
    assert_eq!(ids(&b, t), ["c", "b", "a"]);
    let a = b.items(t).pop().unwrap();
    assert_eq!(a.state, TransferState::Active);
    assert_eq!(a.expires_at_ms, None, "离开待确认后不再有时限");
    assert_eq!(a.name, "a.bin");
    assert_eq!(a.peer, "电脑");
}

#[test]
fn pending_item_carries_meta() {
    let t = Instant::now();
    let mut b = TransferBoard::default();
    b.apply(3, &pending("x", true), t);
    let x = &b.items(t)[0];
    assert_eq!(x.state, TransferState::Pending);
    assert_eq!(x.dir, Direction::In);
    assert_eq!(x.peer, "手机");
    assert_eq!(x.name, "x.zip");
    assert_eq!(x.size, 30 << 20);
    assert_eq!(x.expires_at_ms, Some(1_000));
    assert!(x.risky);
    let v = serde_json::to_value(x).unwrap();
    assert_eq!(v["state"], "pending");
    assert_eq!(v["dir"], "in");
    assert_eq!(v["risky"], true);
}

#[test]
fn progress_updates_known_items_and_is_throttled() {
    let t = Instant::now();
    let mut b = TransferBoard::default();
    assert!(
        !b.apply(1, &progress("ghost", 5), t),
        "不认得的 id 不建条目"
    );
    assert!(b.items(t).is_empty());
    b.apply(1, &state("a", TransferState::Active, None), t);
    assert!(b.apply(1, &progress("a", 10), t), "第一条进度立即广播");
    assert!(!b.apply(1, &progress("a", 20), t + Duration::from_millis(300)));
    assert_eq!(b.items(t)[0].done, 20, "节流只省广播，数值照记");
    assert!(b.apply(1, &progress("a", 30), t + PROGRESS_EMIT_EVERY));
    // 状态变化不节流；收妥时进度补满
    assert!(b.apply(
        1,
        &state("a", TransferState::Done, None),
        t + PROGRESS_EMIT_EVERY
    ));
    assert_eq!(b.items(t)[0].done, 100);
    // 结束后迟到的进度不改
    assert!(!b.apply(1, &progress("a", 40), t + Duration::from_secs(5)));
    assert_eq!(b.items(t)[0].done, 100);
}

#[test]
fn terminal_items_expire_after_an_hour_live_ones_stay() {
    let t = Instant::now();
    let mut b = TransferBoard::default();
    b.apply(1, &pending("p", false), t);
    b.apply(1, &state("d", TransferState::Active, None), t);
    b.apply(
        1,
        &state("d", TransferState::Failed, Some("发送中断")),
        t + Duration::from_secs(60),
    );
    let just_before = t + Duration::from_secs(60) + KEEP_ENDED_FOR - Duration::from_secs(1);
    assert_eq!(ids(&b, just_before), ["d", "p"]);
    let after = t + Duration::from_secs(60) + KEEP_ENDED_FOR;
    assert_eq!(ids(&b, after), ["p"], "结束满 1 小时的移除，按结束时刻算");
    // 之后的事件触发清理
    b.apply(1, &state("n", TransferState::Active, None), after);
    assert_eq!(b.entries.len(), 2);
    assert_eq!(ids(&b, after + Duration::from_secs(36_000)), ["n", "p"]);
}

#[test]
fn keeps_at_most_fifty_dropping_oldest_finished_first() {
    let t = Instant::now();
    let mut b = TransferBoard::default();
    // 最老的两条仍在进行
    b.apply(1, &pending("live0", false), t);
    b.apply(1, &state("live1", TransferState::Active, None), t);
    for i in 0..60 {
        let id = format!("d{i}");
        b.apply(1, &state(&id, TransferState::Done, None), t);
    }
    let got = ids(&b, t);
    assert_eq!(got.len(), KEEP_MAX);
    assert_eq!(got[0], "d59");
    assert!(got.contains(&"live0".to_string()));
    assert!(got.contains(&"live1".to_string()));
    assert!(!got.contains(&"d11".to_string()), "最老的已结束项先被挤掉");
    assert!(got.contains(&"d12".to_string()));
}

#[test]
fn closed_link_fails_only_its_own_live_items() {
    let t = Instant::now();
    let mut b = TransferBoard::default();
    b.apply(1, &pending("old", false), t);
    b.apply(1, &state("done", TransferState::Done, None), t);
    b.apply(2, &state("new", TransferState::Active, None), t);
    assert!(b.close_epoch(1, t, &HashMap::new()));
    let items = b.items(t);
    let get = |id: &str| items.iter().find(|i| i.id == id).unwrap().clone();
    assert_eq!(get("old").state, TransferState::Failed);
    assert_eq!(get("old").reason.as_deref(), Some(SYNC_EXITED));
    assert_eq!(get("done").state, TransferState::Done);
    assert_eq!(get("new").state, TransferState::Active);
    assert!(
        !b.close_epoch(1, t, &HashMap::new()),
        "没有可改的就不算变化"
    );
}

/// 退出前结局已写进记录文件、事件却没送到：按记录收尾，不覆盖成「同步进程已退出」。
#[test]
fn closed_link_keeps_outcomes_already_recorded() {
    let t = Instant::now();
    let mut b = TransferBoard::default();
    b.apply(1, &state("sent", TransferState::Active, None), t);
    b.apply(1, &state("refused", TransferState::Active, None), t);
    b.apply(1, &pending("waiting", false), t);
    b.apply(1, &state("unknown", TransferState::Active, None), t);
    let d = tempfile::tempdir().unwrap();
    let path = d.path().join(wind_sync_ipc::TRANSFER_LOG_FILE);
    let line = |id: &str, st: &str| {
        format!(
            r#"{{"id":"{id}","dir":"in","peer":"p","name":"n","size":100,"ts":1,"state":"{st}","path":""}}"#
        )
    };
    let text = [
        line("sent", "active"),
        line("sent", "done"),
        line("refused", "rejected"),
        line("waiting", "pending"),
        "{坏行".to_string(),
    ]
    .join("\n");
    std::fs::write(&path, text).unwrap();
    let recorded = recorded_states(&path);
    assert_eq!(recorded.get("sent"), Some(&TransferState::Done), "末行为准");
    assert!(b.close_epoch(1, t, &recorded));
    let items = b.items(t);
    let get = |id: &str| items.iter().find(|i| i.id == id).unwrap().clone();
    assert_eq!(
        (get("sent").state, get("sent").done),
        (TransferState::Done, 100)
    );
    assert_eq!(get("sent").reason, None);
    assert_eq!(get("refused").state, TransferState::Rejected);
    for id in ["waiting", "unknown"] {
        assert_eq!(get(id).state, TransferState::Failed, "{id}");
        assert_eq!(get(id).reason.as_deref(), Some(SYNC_EXITED));
    }
    // 读不到记录文件：全按失败
    assert!(recorded_states(&d.path().join("无")).is_empty());
}

#[test]
fn clear_ended_keeps_live_items() {
    let t = Instant::now();
    let mut b = TransferBoard::default();
    b.apply(1, &pending("wait", false), t);
    b.apply(1, &state("run", TransferState::Active, None), t);
    b.apply(1, &state("ok", TransferState::Done, None), t);
    b.apply(1, &state("bad", TransferState::Failed, Some("x")), t);
    assert!(b.clear_ended());
    let ids: Vec<String> = b.items(t).into_iter().map(|i| i.id).collect();
    assert_eq!(ids, ["run", "wait"]);
    assert!(!b.clear_ended(), "没有可清的不算变化");
}

#[test]
fn prompt_once_per_id() {
    let mut b = TransferBoard::default();
    assert!(b.first_prompt("a"));
    assert!(!b.first_prompt("a"));
    assert!(b.first_prompt("b"));
    // 只记最近一批，不无限增长
    for i in 0..(PROMPTED_MAX + 10) {
        b.first_prompt(&format!("x{i}"));
    }
    assert_eq!(b.prompted.len(), PROMPTED_MAX);
}

#[test]
fn pending_decision() {
    let id = "pc-1-1733450000000-0a1f";
    assert_eq!(
        pending_action(true, true, id),
        PendingAction {
            toast: true,
            launch: true
        }
    );
    // 同一 id 第二次：不再提示、不再拉起
    assert_eq!(pending_action(true, false, id), PendingAction::default());
    // 开关关：什么都不做
    assert_eq!(pending_action(false, true, id), PendingAction::default());
    // id 不能安全放进命令行：只提示、不拉起
    assert_eq!(
        pending_action(true, true, "a b --page x"),
        PendingAction {
            toast: true,
            launch: false
        }
    );
}

#[test]
fn launch_limiter_gap_and_per_peer_cap() {
    let t0 = Instant::now();
    let at = |s: u64| t0 + Duration::from_secs(s);
    let mut l = LaunchLimiter::default();
    assert!(l.allow("手机", at(0)));
    // 全局 5 秒一次：换对端也不行
    assert!(!l.allow("平板", at(4)));
    assert!(l.allow("平板", at(5)));
    assert!(l.allow("手机", at(10)));
    assert!(l.allow("手机", at(15)));
    // 手机 60 秒内已 3 次
    assert!(!l.allow("手机", at(20)));
    assert!(l.allow("平板", at(20)));
    // 第一次满 60 秒后又可以
    assert!(!l.allow("手机", at(59)));
    assert!(l.allow("手机", at(60)));
    // 被拒的不计数
    assert!(!l.allow("手机", at(61)));
    assert!(l.allow("电脑", at(65)));
}
