use super::*;
use std::io::{PipeReader, PipeWriter, pipe};
use wind_sync_ipc::{Backend, RoundStats};

/// 桩同步进程：在测试里扮演管道另一头（不起真进程——测试二进制的 stdout 会混进
/// libtest 的头部输出，污染帧流）。
struct Stub {
    from_core: mpsc::Receiver<ToSync>,
    to_core: PipeWriter,
}

impl Stub {
    fn next(&self) -> ToSync {
        self.from_core
            .recv_timeout(Duration::from_secs(5))
            .expect("等不到 core 发来的帧")
    }
    fn send(&mut self, m: FromSync) {
        write_frame(&mut self.to_core, &m).unwrap();
    }
}

struct Rig {
    host: Arc<SyncHost>,
    stub: Stub,
    events: Arc<Mutex<Vec<Value>>>,
    executed: Arc<Mutex<Vec<String>>>,
    notices: Arc<Mutex<Vec<SyncNotice>>>,
    dir: tempfile::TempDir,
}

fn webdav(enabled: bool) -> SyncSettings {
    SyncSettings {
        enabled,
        backend: Some(Backend::Webdav {
            url: "https://dav.example.com/x".into(),
            user: "me".into(),
        }),
        ..Default::default()
    }
}

fn host_in(dir: &Path, installed: bool, timeout: Duration) -> Arc<SyncHost> {
    let paths = Paths {
        settings_file: dir.join("state/sync/settings.toml"),
        state_dir: dir.join("state/sync"),
        userdata_dir: dir.join("user"),
        suffix: "_t".into(),
    };
    let sup = Supervisor::new(|| Err("测试不拉起真进程".into()));
    SyncHost::new(Some(paths), sup, Box::new(move || installed), timeout)
}

/// 造一个已接上桩的 host；`pre` 在接上前写入设置文件。
fn rig_with(pre: Option<SyncSettings>, timeout: Duration) -> Rig {
    let dir = tempfile::tempdir().unwrap();
    if let Some(s) = pre {
        save_settings(&dir.path().join("state/sync/settings.toml"), &s).unwrap();
    }
    rig_in(dir, timeout)
}

/// 用 `dir` 里已备好的设置与快照造一个已接上桩的 host。
fn rig_in(dir: tempfile::TempDir, timeout: Duration) -> Rig {
    let host = host_in(dir.path(), true, timeout);
    let events = Arc::new(Mutex::new(Vec::new()));
    let executed = Arc::new(Mutex::new(Vec::new()));
    host.set_hooks(
        {
            let events = events.clone();
            Box::new(move |v| lock(&events).push(v))
        },
        {
            let executed = executed.clone();
            Box::new(move |m, p| {
                let ids = p.get("ids").and_then(Value::as_array).map(|a| {
                    a.iter()
                        .filter_map(Value::as_str)
                        .collect::<Vec<_>>()
                        .join(",")
                });
                let tag = match (p.get("path").and_then(Value::as_str), ids) {
                    (Some(path), _) => format!("{m} {path}"),
                    (None, Some(ids)) => format!("{m} {ids}"),
                    (None, None) => m.to_string(),
                };
                lock(&executed).push(tag);
                Ok(json!({ "ran": m }))
            })
        },
    );
    let notices = Arc::new(Mutex::new(Vec::new()));
    {
        let notices = notices.clone();
        host.set_notify(Box::new(move |n| lock(&notices).push(n)));
    }
    let stub = attach_stub(&host);
    Rig {
        host,
        stub,
        events,
        executed,
        notices,
        dir,
    }
}

/// 把桩接到 host 上，相当于监护器拉起了同步进程。
fn attach_stub(host: &Arc<SyncHost>) -> Stub {
    let (child_stdin_r, child_stdin_w): (PipeReader, PipeWriter) = pipe().unwrap();
    let (child_stdout_r, child_stdout_w) = pipe().unwrap();
    let (tx, from_core) = mpsc::channel();
    std::thread::spawn(move || {
        let mut r = child_stdin_r;
        while let Ok(Some(m)) = read_frame::<_, ToSync>(&mut r) {
            if tx.send(m).is_err() {
                break;
            }
        }
    });
    host.attach(&mut lock(&host.inner), child_stdin_w, child_stdout_r);
    Stub {
        from_core,
        to_core: child_stdout_w,
    }
}

fn rig() -> Rig {
    rig_with(Some(webdav(true)), COMMAND_TIMEOUT)
}

fn wait_for(mut cond: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(5);
    while !cond() {
        assert!(Instant::now() < end, "等待条件超时");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn phase(h: &SyncHost) -> String {
    h.rpc("sync.status", &Value::Null).unwrap()["phase"]
        .as_str()
        .unwrap()
        .to_string()
}

#[test]
fn hello_comes_first_with_paths_and_settings() {
    let r = rig();
    match r.stub.next() {
        ToSync::Hello {
            suffix,
            userdata_dir,
            state_dir,
            settings,
            portable: _,
        } => {
            assert_eq!(suffix, "_t");
            assert!(userdata_dir.ends_with("user"));
            assert!(state_dir.ends_with("sync"));
            assert_eq!(settings, webdav(true));
        }
        m => panic!("第一帧应是 Hello: {m:?}"),
    }
}

#[test]
fn status_is_cached_and_broadcast_without_secrets() {
    let mut r = rig();
    let status = Status {
        phase: "idle".into(),
        last_ok: Some(100),
        pending: 2,
        conflicts: 1,
        conflict_paths: vec!["config.conflict-a-1.toml".into()],
        has_secret: true,
        joined: true,
        device: "pc".into(),
        group: "home".into(),
        group_name: "家".into(),
        needs_identity: true,
        ..Default::default()
    };
    r.stub.send(FromSync::Status(status.clone()));
    wait_for(|| phase(&r.host) == "idle");
    let st = r.host.rpc("sync.status", &Value::Null).unwrap();
    assert_eq!(
        (
            &st["device"],
            &st["group"],
            &st["group_name"],
            &st["needs_identity"]
        ),
        (&json!("pc"), &json!("home"), &json!("家"), &json!(true))
    );
    assert_eq!(st["pending"], 2);
    assert_eq!(st["conflicts"], 1);
    assert_eq!(st["joined"], true);
    assert_eq!(st["conflict_paths"][0], "config.conflict-a-1.toml");
    assert_eq!(st["last_ok"], 100);
    assert_eq!(st["running"], true);
    // 状态先于广播可见，等这一帧处理完再看广播。
    flush(&mut r);
    let ev = lock(&r.events).clone();
    assert_eq!(ev.last().unwrap()["phase"], "idle", "状态变化应广播");

    let got = r.host.rpc("sync.getSettings", &Value::Null).unwrap();
    assert_eq!(got["has_secret"], true);
    assert_eq!(got["installed"], true);
    let text = got.to_string();
    assert!(!text.contains("password") && !text.contains("secret_key"));

    // 同样的状态再发一次不重复广播。
    let n = lock(&r.events).len();
    r.stub.send(FromSync::Status(status));
    flush(&mut r);
    assert_eq!(lock(&r.events).len(), n);
}

#[test]
fn status_carries_removed_devices_with_data() {
    let mut r = rig();
    r.stub.send(FromSync::Status(Status {
        phase: "idle".into(),
        ..Default::default()
    }));
    wait_for(|| phase(&r.host) == "idle");
    let st = r.host.rpc("sync.status", &Value::Null).unwrap();
    assert!(st.get("removed_with_data").is_none(), "空时省略: {st}");

    r.stub.send(FromSync::Status(Status {
        phase: "idle".into(),
        removed_with_data: vec!["old-pc".into()],
        ..Default::default()
    }));
    wait_for(|| {
        r.host.rpc("sync.status", &Value::Null).unwrap()["removed_with_data"] == json!(["old-pc"])
    });
    // 状态先于广播可见，等这一帧处理完再看广播。
    flush(&mut r);
    let ev = lock(&r.events).clone();
    assert_eq!(ev.last().unwrap()["removed_with_data"], json!(["old-pc"]));
}

#[test]
fn status_carries_usage() {
    let mut r = rig();
    r.stub.send(FromSync::Status(Status {
        phase: "idle".into(),
        ..Default::default()
    }));
    wait_for(|| phase(&r.host) == "idle");
    let st = r.host.rpc("sync.status", &Value::Null).unwrap();
    assert!(st.get("usage").is_none(), "从未统计时省略: {st}");
    assert!(st.get("usage_busy").is_none() && st.get("usage_error").is_none());

    let usage = wind_sync_ipc::Usage {
        computed_at: 1_795_000_000,
        total: 3000,
        blobs: 2000,
        blobs_unreferenced: Some(100),
        devices: vec![wind_sync_ipc::DeviceUsage {
            id: "pc".into(),
            learned: 700,
            stats: 200,
        }],
        other: 100,
        resources: Some(wind_sync_ipc::ResourceUsage {
            themes: 1500,
            ..Default::default()
        }),
        provider: Some(wind_sync_ipc::ProviderUsage {
            used: 9000,
            available: Some(1000),
            quota: None,
        }),
    };
    r.stub.send(FromSync::Status(Status {
        phase: "idle".into(),
        usage: Some(usage.clone()),
        usage_busy: true,
        usage_error: Some("超时".into()),
        ..Default::default()
    }));
    wait_for(|| r.host.rpc("sync.status", &Value::Null).unwrap()["usage_busy"] == json!(true));
    let st = r.host.rpc("sync.status", &Value::Null).unwrap();
    assert_eq!(st["usage"], serde_json::to_value(&usage).unwrap());
    assert_eq!(st["usage_error"], "超时");
    // 状态先于广播可见，等这一帧处理完再看广播。
    flush(&mut r);
    let ev = lock(&r.events).clone();
    assert_eq!(ev.last().unwrap()["usage"]["total"], 3000);
}

#[test]
fn requests_outside_whitelist_are_rejected() {
    let mut r = rig();
    let _hello = r.stub.next();
    r.stub.send(FromSync::Request {
        id: 1,
        method: "system.restart".into(),
        params: json!({}),
    });
    r.stub.send(FromSync::Request {
        id: 2,
        method: "dict.reload".into(),
        params: json!({}),
    });
    match r.stub.next() {
        ToSync::Reply { id: 1, error, .. } => {
            assert!(error.unwrap().contains("白名单"));
        }
        m => panic!("{m:?}"),
    }
    match r.stub.next() {
        ToSync::Reply {
            id: 2,
            result,
            error,
        } => {
            assert!(error.is_none());
            assert_eq!(result.unwrap()["ran"], "dict.reload");
        }
        m => panic!("{m:?}"),
    }
    assert_eq!(*lock(&r.executed), vec!["dict.reload".to_string()]);
}

fn begin(r: &mut Rig, id: u64, method: &str, path: &str) {
    r.stub.send(FromSync::Request {
        id,
        method: method.into(),
        params: json!({ "path": path }),
    });
    assert!(matches!(r.stub.next(), ToSync::Reply { error: None, .. }));
}

fn end_count(r: &Rig, path: &str) -> usize {
    lock(&r.executed)
        .iter()
        .filter(|m| **m == format!("data.endEdit {path}"))
        .count()
}

/// 同步进程被强杀（管道断开）时，经它开的编辑会话由 core 代为结束。
#[test]
fn sessions_left_open_by_a_dead_sync_process_are_ended_by_core() {
    let mut r = rig();
    let _hello = r.stub.next();
    begin(&mut r, 1, "data.beginEdit", "pinyin/user.dict.yaml");
    begin(&mut r, 2, "data.beginEdit", "phrases.dict.yaml");
    begin(&mut r, 3, "data.endEdit", "phrases.dict.yaml");
    let executed = r.executed.clone();
    drop(r.stub);
    wait_for(|| lock(&executed).contains(&"data.endEdit pinyin/user.dict.yaml".to_string()));
    // 已正常结束的不重复结束
    assert_eq!(
        lock(&executed)
            .iter()
            .filter(|m| m.as_str() == "data.endEdit phrases.dict.yaml")
            .count(),
        1
    );
}

#[test]
fn stopping_the_host_ends_sessions_still_open() {
    let mut r = rig();
    let _hello = r.stub.next();
    begin(&mut r, 1, "data.beginEdit", "pinyin/user.dict.yaml");
    r.host.stop();
    assert_eq!(end_count(&r, "pinyin/user.dict.yaml"), 1);
}

#[test]
fn failed_begin_is_not_tracked() {
    let r = rig();
    r.host
        .track_edit(1, "data.beginEdit", &json!({"path": "a"}), false);
    r.host.release_held(None);
    assert_eq!(end_count(&r, "a"), 0);
}

fn ext_request(r: &mut Rig, id: u64, method: &str, ids: &[&str]) {
    r.stub.send(FromSync::Request {
        id,
        method: method.into(),
        params: json!({ "ids": ids }),
    });
    assert!(matches!(r.stub.next(), ToSync::Reply { error: None, .. }));
}

fn count(r: &Rig, tag: &str) -> usize {
    lock(&r.executed).iter().filter(|m| *m == tag).count()
}

#[test]
fn extension_suspend_and_resume_are_whitelisted() {
    assert!(REQUEST_WHITELIST.contains(&"extensions.suspend"));
    assert!(REQUEST_WHITELIST.contains(&"extensions.resume"));
}

/// 同步进程在暂停扩展期间被强杀：core 代为恢复，否则扩展一直停着。
#[test]
fn extensions_suspended_by_a_dead_sync_process_are_resumed_by_core() {
    let mut r = rig();
    let _hello = r.stub.next();
    ext_request(&mut r, 1, "extensions.suspend", &["a", "b"]);
    ext_request(&mut r, 2, "extensions.resume", &["a"]);
    let executed = r.executed.clone();
    drop(r.stub);
    wait_for(|| lock(&executed).contains(&"extensions.resume b".to_string()));
    // 已正常恢复的不重复恢复
    assert!(!lock(&executed).contains(&"extensions.resume a,b".to_string()));
    assert_eq!(
        lock(&executed)
            .iter()
            .filter(|m| m.as_str() == "extensions.resume a")
            .count(),
        1
    );
}

#[test]
fn stopping_the_host_resumes_suspended_extensions() {
    let mut r = rig();
    let _hello = r.stub.next();
    ext_request(&mut r, 1, "extensions.suspend", &["a"]);
    r.host.stop();
    assert_eq!(count(&r, "extensions.resume a"), 1);
}

#[test]
fn edit_sessions_query_is_whitelisted() {
    assert!(REQUEST_WHITELIST.contains(&"data.editSessions"));
}

#[test]
fn every_whitelisted_method_is_executed() {
    let mut r = rig();
    let _hello = r.stub.next();
    for (i, m) in REQUEST_WHITELIST.iter().enumerate() {
        r.stub.send(FromSync::Request {
            id: i as u64,
            method: m.to_string(),
            params: json!({}),
        });
        assert!(matches!(r.stub.next(), ToSync::Reply { error: None, .. }));
    }
    assert_eq!(lock(&r.executed).len(), REQUEST_WHITELIST.len());
}

#[test]
fn command_round_trip() {
    let mut r = rig();
    let _hello = r.stub.next();
    let host = r.host.clone();
    let call = std::thread::spawn(move || {
        host.rpc(
            "sync.command",
            &json!({ "op": "export_key", "args": { "x": 1 } }),
        )
    });
    let id = match r.stub.next() {
        ToSync::Command { id, op, args } => {
            assert_eq!(op, Op::ExportKey);
            assert_eq!(args, json!({ "x": 1 }));
            id
        }
        m => panic!("{m:?}"),
    };
    r.stub
        .send(FromSync::command_reply(id, Ok(json!({"key": "abc"}))));
    assert_eq!(call.join().unwrap().unwrap(), json!({"key": "abc"}));
    assert!(lock(&r.host.pending).is_empty());

    // 同步进程回错误 -> 调用方拿到错误文本。
    let host = r.host.clone();
    let call = std::thread::spawn(move || host.rpc("sync.command", &json!({ "op": "sync_now" })));
    let ToSync::Command { id, .. } = r.stub.next() else {
        panic!()
    };
    r.stub
        .send(FromSync::command_reply(id, Err("同步密钥不对".into())));
    assert!(
        call.join()
            .unwrap()
            .unwrap_err()
            .to_string()
            .contains("同步密钥不对")
    );
}

#[test]
fn command_times_out_and_cleans_up() {
    let mut r = rig_with(Some(webdav(true)), Duration::from_millis(200));
    let _hello = r.stub.next();
    let e = r
        .host
        .rpc("sync.command", &json!({ "op": "sync_now" }))
        .unwrap_err();
    assert!(e.to_string().contains("超时"));
    assert!(lock(&r.host.pending).is_empty());
    let _ = r.stub.next(); // 命令帧
    // 超时后迟到的回执被忽略，不崩。
    r.stub.send(FromSync::command_reply(1, Ok(json!({}))));
}

#[test]
fn command_errors_without_process_or_with_bad_op() {
    let dir = tempfile::tempdir().unwrap();
    let host = host_in(dir.path(), true, COMMAND_TIMEOUT);
    let e = host
        .rpc("sync.command", &json!({ "op": "sync_now" }))
        .unwrap_err();
    assert!(e.to_string().contains("未运行"));
    assert!(host.rpc("sync.command", &json!({ "op": "nope" })).is_err());
    assert!(host.rpc("sync.command", &json!({})).is_err());
}

#[test]
fn command_right_after_enabling_waits_for_the_link() {
    let dir = tempfile::tempdir().unwrap();
    save_settings(&dir.path().join("state/sync/settings.toml"), &webdav(true)).unwrap();
    let host = host_in(dir.path(), true, COMMAND_TIMEOUT);
    let h2 = host.clone();
    let call = std::thread::spawn(move || {
        h2.rpc(
            "sync.command",
            &json!({ "op": "set_secret", "args": { "password": "p" } }),
        )
    });
    std::thread::sleep(Duration::from_millis(300));
    assert!(!call.is_finished(), "进程应在运行但链路未建立：命令应等待");
    let mut stub = attach_stub(&host);
    assert!(matches!(stub.next(), ToSync::Hello { .. }));
    let ToSync::Command { id, op, .. } = stub.next() else {
        panic!("连上后应补发命令")
    };
    assert_eq!(op, Op::SetSecret);
    stub.send(FromSync::command_reply(id, Ok(json!({ "ok": true }))));
    assert_eq!(call.join().unwrap().unwrap(), json!({ "ok": true }));
}

#[test]
fn command_waiting_for_the_link_times_out_with_the_old_error() {
    let dir = tempfile::tempdir().unwrap();
    save_settings(&dir.path().join("state/sync/settings.toml"), &webdav(true)).unwrap();
    let host = host_in(dir.path(), true, COMMAND_TIMEOUT);
    let _ = host.link_wait.set(Duration::from_millis(200));
    let t = Instant::now();
    let e = host
        .rpc("sync.command", &json!({ "op": "sync_now" }))
        .unwrap_err();
    assert!(e.to_string().contains("未运行"));
    assert!(t.elapsed() >= Duration::from_millis(200), "应等满再报错");
    assert!(lock(&host.pending).is_empty());
}

#[test]
fn command_when_disabled_fails_without_waiting() {
    let dir = tempfile::tempdir().unwrap();
    save_settings(&dir.path().join("state/sync/settings.toml"), &webdav(false)).unwrap();
    let host = host_in(dir.path(), true, COMMAND_TIMEOUT);
    let t = Instant::now();
    let e = host
        .rpc("sync.command", &json!({ "op": "sync_now" }))
        .unwrap_err();
    assert!(e.to_string().contains("未运行"));
    assert!(t.elapsed() < Duration::from_secs(1), "未启用应立即报错");
}

#[test]
fn process_exit_fails_waiting_command() {
    let r = rig();
    let Rig { host, stub, .. } = r;
    let h2 = host.clone();
    let call = std::thread::spawn(move || h2.rpc("sync.command", &json!({ "op": "sync_now" })));
    wait_for(|| !lock(&host.pending).is_empty());
    drop(stub.to_core); // 同步进程 stdout 关闭
    let e = call.join().unwrap().unwrap_err();
    assert!(e.to_string().contains("已退出"));
    assert_eq!(phase(&host), "starting", "已启用但进程不在：等待重启");
}

#[test]
fn disabling_pushes_settings_then_shutdown() {
    let r = rig();
    let _hello = r.stub.next();
    r.host
        .rpc("sync.setSettings", &json!({ "settings": webdav(false) }))
        .unwrap();
    assert!(matches!(r.stub.next(), ToSync::Settings(s) if !s.enabled));
    assert!(matches!(r.stub.next(), ToSync::Shutdown));
    assert!(!lock(&r.host.inner).sup.wanted());
    assert_eq!(phase(&r.host), "disabled");
    assert!(lock(&r.host.inner).link.is_none());
}

#[test]
fn settings_are_validated_persisted_and_secret_free() {
    let dir = tempfile::tempdir().unwrap();
    let host = host_in(dir.path(), true, COMMAND_TIMEOUT);
    let file = dir.path().join("state/sync/settings.toml");

    let bad = json!({ "enabled": true });
    assert!(host.rpc("sync.setSettings", &bad).is_err());
    assert!(!file.exists(), "校验失败不落盘");

    host.rpc("sync.setSettings", &json!({ "settings": webdav(true) }))
        .unwrap();
    assert_eq!(load_settings(&file), webdav(true));
    let text = std::fs::read_to_string(&file).unwrap();
    assert!(!text.to_lowercase().contains("password"), "{text}");
    assert!(lock(&host.inner).sup.wanted(), "启用且已安装 -> 期望运行");

    // 重新构造（相当于服务重启）读回同一份设置。
    let again = host_in(dir.path(), true, COMMAND_TIMEOUT);
    assert!(lock(&again.inner).sup.wanted());
    assert_eq!(
        again.rpc("sync.getSettings", &Value::Null).unwrap()["settings"]["enabled"],
        true
    );
}

#[test]
fn s3_settings_round_trip_through_toml() {
    let s = SyncSettings {
        enabled: true,
        backend: Some(Backend::S3 {
            endpoint: "https://s3.example.com".into(),
            region: "auto".into(),
            bucket: "b".into(),
            prefix: "w/".into(),
            access_key_id: "AK".into(),
            path_style: true,
        }),
        interval_min: 30,
        ..Default::default()
    };
    let dir = tempfile::tempdir().unwrap();
    let f = dir.path().join("s.toml");
    save_settings(&f, &s).unwrap();
    assert_eq!(load_settings(&f), s);
}

#[test]
fn corrupt_settings_file_falls_back_to_default_without_overwrite() {
    let dir = tempfile::tempdir().unwrap();
    let f = dir.path().join("state/sync/settings.toml");
    std::fs::create_dir_all(f.parent().unwrap()).unwrap();
    std::fs::write(&f, "enabled = [").unwrap();
    let host = host_in(dir.path(), true, COMMAND_TIMEOUT);
    assert!(!lock(&host.inner).settings.enabled);
    assert_eq!(std::fs::read_to_string(&f).unwrap(), "enabled = [");
}

#[test]
fn not_installed_is_reported_and_never_started() {
    let dir = tempfile::tempdir().unwrap();
    let f = dir.path().join("state/sync/settings.toml");
    save_settings(&f, &webdav(true)).unwrap();
    let host = host_in(dir.path(), false, COMMAND_TIMEOUT);
    assert!(!lock(&host.inner).sup.wanted(), "未安装不设期望态");
    host.tick(Instant::now());
    assert_eq!(phase(&host), "not_installed");
    let g = host.rpc("sync.getSettings", &Value::Null).unwrap();
    assert_eq!(g["installed"], false);
}

#[test]
fn unknown_sync_method_is_an_error() {
    let dir = tempfile::tempdir().unwrap();
    let host = host_in(dir.path(), true, COMMAND_TIMEOUT);
    assert!(host.rpc("sync.nope", &Value::Null).is_err());
}

#[test]
fn stale_link_messages_are_ignored() {
    let mut r = rig();
    // 模拟重新拉起：epoch 前进后，旧读线程的 Status 不得写进状态。
    lock(&r.host.inner).epoch += 1;
    lock(&r.host.inner).link.as_mut().unwrap().epoch += 1;
    r.stub.send(FromSync::Status(Status {
        phase: "old".into(),
        ..Default::default()
    }));
    std::thread::sleep(Duration::from_millis(150));
    assert_ne!(phase(&r.host), "old");
    let _ = &r.dir;
}

// ── 立即同步与提示 ─────────────────────────────────────

/// 已加入同步库的本机报来的状态（后台提示只给已加入的本机）。
fn round_status(phase: &str, round: u64, last: Option<RoundStats>) -> Status {
    Status {
        phase: phase.into(),
        round,
        last_round: last,
        joined: true,
        ..Default::default()
    }
}

fn ok_round(downloaded: u32, uploaded: u32) -> Option<RoundStats> {
    Some(RoundStats {
        ok: true,
        downloaded,
        uploaded,
        ..Default::default()
    })
}

fn fail_round(why: &str) -> Option<RoundStats> {
    Some(RoundStats {
        ok: false,
        error: Some(why.into()),
        ..Default::default()
    })
}

fn notices(r: &Rig) -> Vec<SyncNotice> {
    lock(&r.notices).clone()
}

/// 主动同步一次：立即返回；桩收下 `SyncNow` 命令并按 `reply` 回执，等工作线程收尾。
fn run_active(r: &mut Rig, reply: Result<Value, String>) -> Value {
    let v = r.host.sync_now_active();
    loop {
        if let ToSync::Command { id, op, .. } = r.stub.next() {
            assert_eq!(op, Op::SyncNow);
            r.stub.send(FromSync::command_reply(id, reply));
            break;
        }
    }
    wait_for(|| !r.host.now_in_flight.load(Ordering::SeqCst));
    // 提示在清标志之后才发，等一拍。
    std::thread::sleep(Duration::from_millis(60));
    v
}

fn send_status(r: &mut Rig, s: Status) {
    r.stub.send(FromSync::Status(s.clone()));
    // 通知在状态写入之后才发，等这一帧处理完。
    flush(r);
    assert_eq!(lock(&r.host.inner).status, s);
}

#[test]
fn sync_now_when_disabled_does_not_launch() {
    let dir = tempfile::tempdir().unwrap();
    let launched = Arc::new(AtomicU64::new(0));
    let sup = {
        let launched = launched.clone();
        Supervisor::new(move || {
            launched.fetch_add(1, Ordering::SeqCst);
            Err("测试不拉起真进程".into())
        })
    };
    let paths = Paths {
        settings_file: dir.path().join("state/sync/settings.toml"),
        state_dir: dir.path().join("state/sync"),
        userdata_dir: dir.path().join("user"),
        suffix: "_t".into(),
    };
    let host = SyncHost::new(Some(paths), sup, Box::new(|| true), COMMAND_TIMEOUT);
    let got = Arc::new(Mutex::new(Vec::new()));
    {
        let got = got.clone();
        host.set_notify(Box::new(move |n| lock(&got).push(n)));
    }
    let v = host.sync_now_active();
    host.tick(Instant::now());
    assert_eq!(v["outcome"], "disabled");
    assert_eq!(*lock(&got), vec![SyncNotice::Disabled]);
    assert_eq!(launched.load(Ordering::SeqCst), 0);
}

#[test]
fn active_sync_notifies_done_once() {
    let mut r = rig();
    let _hello = r.stub.next();
    let v = run_active(&mut r, Ok(json!({ "queued": true, "ticket": 3 })));
    assert_eq!(v, json!({ "outcome": "requested" }));
    send_status(&mut r, round_status("idle", 2, ok_round(1, 1)));
    assert!(notices(&r).is_empty(), "round 2 早于票号");
    send_status(&mut r, round_status("idle", 3, ok_round(2, 0)));
    send_status(&mut r, round_status("idle", 4, ok_round(5, 5)));
    assert_eq!(notices(&r), vec![SyncNotice::Done(ok_round(2, 0).unwrap())]);
}

#[test]
fn busy_then_done() {
    let mut r = rig();
    let _hello = r.stub.next();
    let v = run_active(
        &mut r,
        Ok(json!({ "queued": false, "busy": true, "ticket": 5 })),
    );
    assert_eq!(v, json!({ "outcome": "requested" }));
    assert_eq!(notices(&r), vec![SyncNotice::Busy]);
    send_status(&mut r, round_status("idle", 5, ok_round(0, 0)));
    assert_eq!(
        notices(&r),
        vec![SyncNotice::Busy, SyncNotice::Done(ok_round(0, 0).unwrap())]
    );
}

#[test]
fn command_error_is_reported_as_failed() {
    let mut r = rig();
    let _hello = r.stub.next();
    let v = run_active(&mut r, Err("同步密钥不对".into()));
    assert_eq!(v["outcome"], "requested");
    assert_eq!(notices(&r), vec![SyncNotice::Failed("同步密钥不对".into())]);
}

#[test]
fn background_failure_notifies_once_until_recovered() {
    let mut r = rig();
    send_status(&mut r, round_status("error", 1, fail_round("网络不通")));
    send_status(&mut r, round_status("error", 2, fail_round("网络不通")));
    assert_eq!(
        notices(&r),
        vec![SyncNotice::BackgroundFailed("网络不通".into())]
    );
    send_status(&mut r, round_status("idle", 3, ok_round(0, 0)));
    send_status(&mut r, round_status("error", 4, fail_round("又断了")));
    assert_eq!(
        notices(&r),
        vec![
            SyncNotice::BackgroundFailed("网络不通".into()),
            SyncNotice::BackgroundFailed("又断了".into()),
        ]
    );
}

#[test]
fn active_failure_is_not_double_reported() {
    let mut r = rig();
    let _hello = r.stub.next();
    run_active(&mut r, Ok(json!({ "queued": true, "ticket": 1 })));
    let mut s = round_status("error", 1, fail_round("服务器 500"));
    s.last_error = Some("服务器 500".into());
    send_status(&mut r, s);
    send_status(&mut r, round_status("error", 2, fail_round("服务器 500")));
    assert_eq!(notices(&r), vec![SyncNotice::Failed("服务器 500".into())]);
}

#[test]
fn ticket_abandoned_when_sync_disabled() {
    let mut r = rig();
    let _hello = r.stub.next();
    run_active(&mut r, Ok(json!({ "queued": true, "ticket": 9 })));
    r.host
        .rpc("sync.setSettings", &json!({ "settings": webdav(false) }))
        .unwrap();
    r.host.tick(Instant::now());
    r.host.tick(Instant::now());
    assert_eq!(notices(&r), vec![SyncNotice::Failed("已停用".into())]);
    assert!(lock(&r.host.inner).track.ticket.is_none());
}

#[test]
fn ticket_abandoned_when_halted() {
    let mut r = rig();
    let _hello = r.stub.next();
    run_active(&mut r, Ok(json!({ "queued": true, "ticket": 9 })));
    let mut s = round_status("halted", 1, None);
    s.last_error = Some("设备号被占用".into());
    send_status(&mut r, s);
    assert_eq!(notices(&r), vec![SyncNotice::Failed("设备号被占用".into())]);
}

#[test]
fn ticket_times_out() {
    let mut r = rig();
    let _hello = r.stub.next();
    let base = Instant::now();
    let offset = Arc::new(Mutex::new(Duration::ZERO));
    {
        let offset = offset.clone();
        r.host.set_clock(Box::new(move || base + *lock(&offset)));
    }
    run_active(&mut r, Ok(json!({ "queued": true, "ticket": 9 })));
    *lock(&offset) = Duration::from_secs(9 * 60);
    r.host.pump();
    assert!(notices(&r).is_empty(), "{:?}", notices(&r));
    *lock(&offset) = Duration::from_secs(11 * 60);
    r.host.pump();
    r.host.pump();
    assert_eq!(
        notices(&r),
        vec![SyncNotice::Failed("等待超过 10 分钟".into())]
    );
}

#[test]
fn enabled_hook_fires_initially_and_on_change() {
    let dir = tempfile::tempdir().unwrap();
    let host = host_in(dir.path(), true, COMMAND_TIMEOUT);
    let got = Arc::new(Mutex::new(Vec::new()));
    {
        let got = got.clone();
        host.set_enabled_hook(Box::new(move |e| lock(&got).push(e)));
    }
    host.rpc("sync.setSettings", &json!({ "settings": webdav(true) }))
        .unwrap();
    host.rpc("sync.setSettings", &json!({ "settings": webdav(true) }))
        .unwrap();
    host.rpc("sync.setSettings", &json!({ "settings": webdav(false) }))
        .unwrap();
    assert_eq!(*lock(&got), vec![false, true, false]);
}

#[test]
fn notice_text_formats() {
    let done = |d, u, c| {
        notice_text(&SyncNotice::Done(RoundStats {
            ok: true,
            downloaded: d,
            uploaded: u,
            conflicts: c,
            ..Default::default()
        }))
    };
    assert_eq!(done(0, 0, 0), "同步完成");
    assert_eq!(done(2, 3, 0), "同步完成：收到 2 个文件、上传 3 个");
    assert_eq!(done(0, 3, 0), "同步完成：上传 3 个");
    assert_eq!(done(2, 0, 0), "同步完成：收到 2 个文件");
    assert_eq!(
        done(2, 3, 1),
        "同步完成：收到 2 个文件、上传 3 个，1 个冲突"
    );
    assert_eq!(done(0, 0, 2), "同步完成，2 个冲突");
    assert_eq!(notice_text(&SyncNotice::Failed("x".into())), "同步失败：x");
    assert_eq!(notice_text(&SyncNotice::Busy), "正在同步，完成后会提示");
    assert_eq!(notice_text(&SyncNotice::Disabled), "数据同步未启用");
    assert_eq!(
        notice_text(&SyncNotice::BackgroundFailed("y".into())),
        "数据同步出错：y"
    );
}

#[test]
fn background_failure_dedups_across_retry_cycles() {
    let mut r = rig();
    for st in [
        round_status("error", 1, fail_round("断网")),
        round_status("syncing", 1, fail_round("断网")),
        round_status("error", 2, fail_round("断网")),
        round_status("syncing", 2, fail_round("断网")),
        round_status("idle", 3, ok_round(0, 0)),
        round_status("syncing", 3, ok_round(0, 0)),
        round_status("error", 4, fail_round("又断")),
    ] {
        send_status(&mut r, st);
    }
    assert_eq!(
        notices(&r),
        vec![
            SyncNotice::BackgroundFailed("断网".into()),
            SyncNotice::BackgroundFailed("又断".into()),
        ]
    );
}

#[test]
fn active_failure_then_retries_reports_once() {
    let mut r = rig();
    let _hello = r.stub.next();
    run_active(&mut r, Ok(json!({ "queued": true, "ticket": 1 })));
    for st in [
        round_status("error", 1, fail_round("500")),
        round_status("syncing", 1, fail_round("500")),
        round_status("error", 2, fail_round("500")),
    ] {
        send_status(&mut r, st);
    }
    assert_eq!(notices(&r), vec![SyncNotice::Failed("500".into())]);
}

#[test]
fn sync_now_returns_without_waiting_for_the_reply() {
    let mut r = rig();
    let _hello = r.stub.next();
    let t = Instant::now();
    let v = r.host.sync_now_active();
    assert_eq!(v["outcome"], "requested");
    assert!(t.elapsed() < Duration::from_secs(2));
    // 回执未到时再点：不另起线程，只会有一帧 SyncNow。
    r.host.sync_now_active();
    let ToSync::Command { id, .. } = r.stub.next() else {
        panic!()
    };
    assert!(
        r.stub
            .from_core
            .recv_timeout(Duration::from_millis(200))
            .is_err()
    );
    r.stub.send(FromSync::command_reply(
        id,
        Ok(json!({ "queued": true, "ticket": 1 })),
    ));
    wait_for(|| !r.host.now_in_flight.load(Ordering::SeqCst));
}

#[test]
fn reply_without_ticket_is_a_failure() {
    let mut r = rig();
    let _hello = r.stub.next();
    run_active(&mut r, Ok(json!({ "queued": true })));
    assert_eq!(
        notices(&r),
        vec![SyncNotice::Failed("同步进程回执缺少票号".into())]
    );
}

#[test]
fn reply_after_abandonment_is_ignored() {
    let mut r = rig();
    let _hello = r.stub.next();
    let base = Instant::now();
    let offset = Arc::new(Mutex::new(Duration::ZERO));
    {
        let offset = offset.clone();
        r.host.set_clock(Box::new(move || base + *lock(&offset)));
    }
    r.host.sync_now_active();
    let ToSync::Command { id, .. } = r.stub.next() else {
        panic!()
    };
    *lock(&offset) = Duration::from_secs(11 * 60);
    r.host.pump();
    assert_eq!(
        notices(&r),
        vec![SyncNotice::Failed("等待超过 10 分钟".into())]
    );
    r.stub.send(FromSync::command_reply(
        id,
        Ok(json!({ "queued": true, "ticket": 1 })),
    ));
    wait_for(|| !r.host.now_in_flight.load(Ordering::SeqCst));
    assert_eq!(notices(&r).len(), 1, "放弃之后的回执不再报");
}

#[test]
fn free_retry_phase_flapping_never_notifies_until_a_round_fails() {
    let mut r = rig();
    send_status(&mut r, round_status("idle", 3, ok_round(0, 0)));
    for st in [
        round_status("error", 3, ok_round(0, 0)),
        round_status("syncing", 3, ok_round(0, 0)),
        round_status("error", 3, ok_round(0, 0)),
        round_status("syncing", 3, ok_round(0, 0)),
        round_status("error", 3, ok_round(0, 0)),
    ] {
        send_status(&mut r, st);
    }
    assert!(
        notices(&r).is_empty(),
        "稍后重试不结束一轮: {:?}",
        notices(&r)
    );
    send_status(&mut r, round_status("error", 4, fail_round("断网")));
    assert_eq!(
        notices(&r),
        vec![SyncNotice::BackgroundFailed("断网".into())]
    );
}

/// 同步进程一起来就失败、很快熔断的 host（设置与快照由调用方先写进 `dir`）。
fn tripping_host(dir: &Path) -> (Arc<SyncHost>, Arc<Mutex<Vec<SyncNotice>>>) {
    use wind_supervise::backoff::Backoff;
    let sup = Supervisor::new(|| Err("起不来".into())).with_backoff(Backoff::new(
        Duration::from_millis(1),
        Duration::from_secs(60),
        1,
    ));
    let paths = Paths {
        settings_file: dir.join("state/sync/settings.toml"),
        state_dir: dir.join("state/sync"),
        userdata_dir: dir.join("user"),
        suffix: "_t".into(),
    };
    let host = SyncHost::new(Some(paths), sup, Box::new(|| true), COMMAND_TIMEOUT);
    let got = Arc::new(Mutex::new(Vec::new()));
    {
        let got = got.clone();
        host.set_notify(Box::new(move |n| lock(&got).push(n)));
    }
    (host, got)
}

fn write_snapshot(dir: &Path, json: &str) {
    let state = dir.join("state/sync");
    std::fs::create_dir_all(&state).unwrap();
    std::fs::write(state.join("last_status.json"), json).unwrap();
}

#[test]
fn supervisor_trip_notifies_once() {
    let dir = tempfile::tempdir().unwrap();
    save_settings(&dir.path().join("state/sync/settings.toml"), &webdav(true)).unwrap();
    write_snapshot(dir.path(), r#"{"has_secret":true,"joined":true}"#);
    let (host, got) = tripping_host(dir.path());
    for _ in 0..5 {
        host.tick(Instant::now());
    }
    assert_eq!(phase(&host), "error");
    assert_eq!(
        *lock(&got),
        vec![SyncNotice::BackgroundFailed(
            "同步进程反复退出，已停止自动同步".into()
        )]
    );
    for _ in 0..5 {
        host.tick(Instant::now());
    }
    assert_eq!(lock(&got).len(), 1, "保持熔断不再提示");
}

#[test]
fn second_click_while_ticket_pending_says_busy() {
    let mut r = rig();
    let _hello = r.stub.next();
    run_active(&mut r, Ok(json!({ "queued": true, "ticket": 3 })));
    let v = r.host.sync_now_active();
    assert_eq!(v, json!({ "outcome": "requested" }));
    assert_eq!(notices(&r), vec![SyncNotice::Busy]);
}

fn conflict_round(n: u32) -> Option<RoundStats> {
    Some(RoundStats {
        ok: true,
        conflicts: n,
        ..Default::default()
    })
}

#[test]
fn background_conflict_notifies_once_until_cleared() {
    let mut r = rig();
    send_status(&mut r, round_status("idle", 1, conflict_round(2)));
    send_status(&mut r, round_status("idle", 2, conflict_round(2)));
    assert_eq!(notices(&r), vec![SyncNotice::BackgroundConflict(2)]);
    send_status(&mut r, round_status("idle", 3, ok_round(0, 0)));
    send_status(&mut r, round_status("idle", 4, conflict_round(1)));
    assert_eq!(
        notices(&r),
        vec![
            SyncNotice::BackgroundConflict(2),
            SyncNotice::BackgroundConflict(1)
        ]
    );
}

#[test]
fn active_round_conflicts_are_in_done_only() {
    let mut r = rig();
    let _hello = r.stub.next();
    run_active(&mut r, Ok(json!({ "queued": true, "ticket": 1 })));
    send_status(&mut r, round_status("idle", 1, conflict_round(3)));
    send_status(&mut r, round_status("idle", 2, conflict_round(3)));
    assert_eq!(
        notices(&r),
        vec![SyncNotice::Done(conflict_round(3).unwrap())]
    );
}

#[test]
fn background_conflict_text() {
    assert_eq!(
        notice_text(&SyncNotice::BackgroundConflict(4)),
        "同步产生 4 个冲突，请到设置页处理"
    );
}

#[test]
fn ticket_timeout_does_not_count_syncing_time_and_ignores_last_error() {
    let mut r = rig();
    let _hello = r.stub.next();
    let base = Instant::now();
    let offset = Arc::new(Mutex::new(Duration::ZERO));
    {
        let offset = offset.clone();
        r.host.set_clock(Box::new(move || base + *lock(&offset)));
    }
    run_active(&mut r, Ok(json!({ "queued": true, "ticket": 9 })));
    *lock(&offset) = Duration::from_secs(11 * 60);
    send_status(&mut r, round_status("syncing", 8, ok_round(0, 0)));
    assert!(notices(&r).is_empty(), "同步中不计时: {:?}", notices(&r));
    *lock(&offset) = Duration::from_secs(15 * 60);
    let mut s = round_status("idle", 8, ok_round(0, 0));
    s.last_error = Some("旧错误".into());
    send_status(&mut r, s);
    assert!(notices(&r).is_empty(), "从同步结束起算: {:?}", notices(&r));
    *lock(&offset) = Duration::from_secs(26 * 60);
    r.host.pump();
    assert_eq!(
        notices(&r),
        vec![SyncNotice::Failed("等待超过 10 分钟".into())]
    );
}

#[test]
fn error_already_present_at_attach_does_not_notify() {
    let mut r = rig();
    let mut s = round_status("error", 0, None);
    s.last_error = Some("网络不通".into());
    send_status(&mut r, s);
    send_status(&mut r, round_status("error", 1, fail_round("网络不通")));
    assert!(notices(&r).is_empty(), "{:?}", notices(&r));
    send_status(&mut r, round_status("idle", 2, ok_round(0, 0)));
    send_status(&mut r, round_status("error", 3, fail_round("又断")));
    assert_eq!(
        notices(&r),
        vec![SyncNotice::BackgroundFailed("又断".into())]
    );
}

fn identity_status() -> Status {
    Status {
        phase: "idle".into(),
        has_secret: true,
        joined: true,
        has_key: true,
        key_state: "circle".into(),
        circle: "ab12cd".into(),
        device: "pc".into(),
        device_name: "家里电脑".into(),
        group: "home".into(),
        group_name: "家".into(),
        ..Default::default()
    }
}

/// 同步进程没在跑（停用）时，重启后的 core 仍报出上次的身份；第一份真实状态再覆盖。
#[test]
fn identity_snapshot_survives_restart_while_disabled() {
    let dir = tempfile::tempdir().unwrap();
    let mut off = webdav(false);
    off.enabled = false;
    save_settings(&dir.path().join("state/sync/settings.toml"), &off).unwrap();
    IdentitySnapshot::of(&identity_status()).save(&dir.path().join("state/sync"));

    let host = host_in(dir.path(), true, COMMAND_TIMEOUT);
    let v = host.view(&lock(&host.inner));
    assert_eq!(v["phase"], "disabled");
    assert_eq!(
        (v["joined"].clone(), v["device"].clone(), v["group"].clone()),
        (json!(true), json!("pc"), json!("home"))
    );
    assert_eq!(v["has_secret"], true);
    assert_eq!(v["device_name"], "家里电脑");
    // 剪贴板卡靠这两项决定配对按钮与圈号行，进程停着也要有
    assert_eq!(v["key_state"], "circle");
    assert_eq!(v["circle"], "ab12cd");

    // 接上进程后，第一份真实状态到来前不清空
    let mut stub = attach_stub(&host);
    assert!(lock(&host.inner).status.joined);
    let real = Status {
        phase: "idle".into(),
        device: "pc-2".into(),
        ..Default::default()
    };
    stub.send(FromSync::Status(real.clone()));
    wait_for(|| lock(&host.inner).status == real);
    // 真实状态变了身份，快照随之更新
    wait_for(|| IdentitySnapshot::load(&dir.path().join("state/sync")).device == "pc-2");
    assert!(!IdentitySnapshot::load(&dir.path().join("state/sync")).joined);
}

/// 快照文件损坏：按默认处理，不 panic。
#[test]
fn corrupt_identity_snapshot_falls_back_to_default() {
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path().join("state/sync");
    std::fs::create_dir_all(&state).unwrap();
    std::fs::write(IdentitySnapshot::file(&state), b"{not json").unwrap();
    assert_eq!(IdentitySnapshot::load(&state), IdentitySnapshot::default());
    let host = host_in(dir.path(), true, COMMAND_TIMEOUT);
    assert!(!lock(&host.inner).status.joined);
}

/// 等 host 拉起同步进程并接上桩，读掉 Hello，返回桩与收到的命令号。
fn expect_link_command(host: &Arc<SyncHost>, op: Op) -> (Stub, u64) {
    wait_for(|| lock(&host.inner).sup.wanted());
    let stub = attach_stub(host);
    assert!(matches!(stub.next(), ToSync::Hello { settings, .. } if !settings.enabled));
    let ToSync::Command { id, op: got, .. } = stub.next() else {
        panic!("应收到命令");
    };
    assert_eq!(got, op);
    (stub, id)
}

fn settings_path(dir: &tempfile::TempDir) -> PathBuf {
    dir.path().join("state/sync/settings.toml")
}

/// 配置文本命令在未启用时临时拉起同步进程：失败按设置收回；导入成功后采用同步进程写好的设置文件，继续运行。
#[test]
fn link_commands_hold_the_process_while_disabled() {
    let dir = tempfile::tempdir().unwrap();
    let host = host_in(dir.path(), true, COMMAND_TIMEOUT);
    assert!(!lock(&host.inner).sup.wanted());

    let h = host.clone();
    let call = std::thread::spawn(move || h.rpc("sync.command", &json!({ "op": "export_link" })));
    let (mut stub, id) = expect_link_command(&host, Op::ExportLink);
    stub.send(FromSync::command_reply(id, Err("尚未配置存储后端".into())));
    assert!(call.join().unwrap().is_err());
    assert!(matches!(stub.next(), ToSync::Shutdown));
    assert!(!lock(&host.inner).sup.wanted(), "失败后按设置收回");

    let h = host.clone();
    let call = std::thread::spawn(move || h.rpc("sync.command", &json!({ "op": "import_link" })));
    let (mut stub, id) = expect_link_command(&host, Op::ImportLink);
    // 同步进程先写好设置文件再回执
    save_settings(&settings_path(&dir), &webdav(true)).unwrap();
    stub.send(FromSync::command_reply(id, Ok(json!({ "ok": true }))));
    assert!(call.join().unwrap().is_ok());
    assert!(matches!(stub.next(), ToSync::Settings(s) if s == webdav(true)));
    assert!(lock(&host.inner).sup.wanted(), "导入后已启用，继续运行");
    assert_eq!(lock(&host.inner).settings, webdav(true));
}

/// 导入等不到回执：回「结果未知」；同步进程迟些写好设置并回执后，core 仍采用设置文件。
#[test]
fn slow_import_reports_unknown_then_adopts_settings_file() {
    let dir = tempfile::tempdir().unwrap();
    let host = host_in(dir.path(), true, COMMAND_TIMEOUT);
    let _ = host.import_wait.set(Duration::from_millis(100));
    let h = host.clone();
    let call = std::thread::spawn(move || h.rpc("sync.command", &json!({ "op": "import_link" })));
    let (mut stub, id) = expect_link_command(&host, Op::ImportLink);
    let e = call.join().unwrap().unwrap_err();
    assert_eq!(e.to_string(), wind_sync_ipc::LINK_IMPORT_UNKNOWN);
    assert!(lock(&host.inner).sup.wanted(), "导入没结束，不收回");
    save_settings(&settings_path(&dir), &webdav(true)).unwrap();
    stub.send(FromSync::command_reply(id, Ok(json!({ "ok": true }))));
    wait_for(|| lock(&host.inner).settings == webdav(true));
    assert!(lock(&host.inner).sup.wanted());
}

/// 导入成功但设置文件读不出：向设置端报错，不当作成功。
#[test]
fn import_reports_error_when_settings_cannot_be_adopted() {
    let dir = tempfile::tempdir().unwrap();
    let host = host_in(dir.path(), true, COMMAND_TIMEOUT);
    let h = host.clone();
    let call = std::thread::spawn(move || h.rpc("sync.command", &json!({ "op": "import_link" })));
    let (mut stub, id) = expect_link_command(&host, Op::ImportLink);
    std::fs::create_dir_all(settings_path(&dir).parent().unwrap()).unwrap();
    std::fs::write(settings_path(&dir), "enabled = [").unwrap();
    stub.send(FromSync::command_reply(id, Ok(json!({ "ok": true }))));
    let e = call.join().unwrap().unwrap_err().to_string();
    assert!(
        e.starts_with(wind_sync_ipc::LINK_IMPORT_ADOPT_FAILED),
        "{e}"
    );
}

/// 导入进行中（含设置端等超时之后）拒绝改设置与改配置的命令；结束后恢复。
#[test]
fn settings_changes_are_refused_while_importing() {
    let dir = tempfile::tempdir().unwrap();
    let host = host_in(dir.path(), true, COMMAND_TIMEOUT);
    let _ = host.import_wait.set(Duration::from_millis(50));
    let h = host.clone();
    let call = std::thread::spawn(move || h.rpc("sync.command", &json!({ "op": "import_link" })));
    let (mut stub, id) = expect_link_command(&host, Op::ImportLink);
    assert_eq!(
        call.join().unwrap().unwrap_err().to_string(),
        wind_sync_ipc::LINK_IMPORT_UNKNOWN
    );
    let busy = wind_sync_ipc::LINK_IMPORT_BUSY;
    let e = host
        .rpc("sync.setSettings", &json!({ "settings": webdav(false) }))
        .unwrap_err();
    assert_eq!(e.to_string(), busy);
    for op in [
        "set_secret",
        "import_link",
        "import_key",
        "confirm_identity",
    ] {
        let e = host.rpc("sync.command", &json!({ "op": op })).unwrap_err();
        assert_eq!(e.to_string(), busy, "{op}");
    }
    save_settings(&settings_path(&dir), &webdav(true)).unwrap();
    stub.send(FromSync::command_reply(id, Ok(json!({ "ok": true }))));
    wait_for(|| host.importing.load(Ordering::SeqCst) == 0);
    host.rpc("sync.setSettings", &json!({ "settings": webdav(true) }))
        .unwrap();
}

/// 后台等导入也超时：同步进程退出（写完设置后）时 core 再重读一次设置文件。
#[test]
fn unsettled_import_is_adopted_when_the_process_exits() {
    let dir = tempfile::tempdir().unwrap();
    let host = host_in(dir.path(), true, COMMAND_TIMEOUT);
    let _ = host.import_wait.set(Duration::from_millis(50));
    let _ = host.import_background_wait.set(Duration::from_millis(100));
    let h = host.clone();
    let call = std::thread::spawn(move || h.rpc("sync.command", &json!({ "op": "import_link" })));
    let (stub, _id) = expect_link_command(&host, Op::ImportLink);
    assert!(call.join().unwrap().is_err());
    // 后台放弃等待后按设置收回：同步进程收到 Shutdown
    assert!(matches!(stub.next(), ToSync::Shutdown));
    assert_eq!(lock(&host.inner).settings, SyncSettings::default());
    // 同步进程其实还在导入，写好设置后才退出
    save_settings(&settings_path(&dir), &webdav(true)).unwrap();
    drop(stub.to_core);
    wait_for(|| lock(&host.inner).settings == webdav(true));
}

/// 服务停止后，导入线程收尾不再改设置、不再拉起同步进程。
#[test]
fn stopping_host_does_not_adopt_or_relaunch_after_import() {
    let dir = tempfile::tempdir().unwrap();
    let host = host_in(dir.path(), true, COMMAND_TIMEOUT);
    let h = host.clone();
    let call = std::thread::spawn(move || h.rpc("sync.command", &json!({ "op": "import_link" })));
    let (_stub, _id) = expect_link_command(&host, Op::ImportLink);
    save_settings(&settings_path(&dir), &webdav(true)).unwrap();
    host.stop();
    assert!(call.join().unwrap().is_err());
    wait_for(|| host.importing.load(Ordering::SeqCst) == 0);
    assert_eq!(lock(&host.inner).settings, SyncSettings::default());
    assert!(!lock(&host.inner).sup.wanted());
}

fn clear_args() -> Value {
    json!({ "op": "clear_config", "args": { "confirm": true } })
}

/// 清除同步配置：同步进程删完文件回执后，core 采用默认设置（不重写设置文件）、清掉身份快照、收回进程。
#[test]
fn clear_config_adopts_defaults_and_stops_the_process() {
    let mut r = rig();
    assert!(matches!(r.stub.next(), ToSync::Hello { .. }));
    let state = r.dir.path().join("state/sync");
    send_status(&mut r, identity_status());
    wait_for(|| IdentitySnapshot::file(&state).exists());

    let h = r.host.clone();
    let call = std::thread::spawn(move || h.rpc("sync.command", &clear_args()));
    let ToSync::Command { id, op, args } = r.stub.next() else {
        panic!("应收到命令");
    };
    assert_eq!((op, args), (Op::ClearConfig, json!({ "confirm": true })));
    // 同步进程：删掉设置与状态目录，先报新状态再回执
    std::fs::remove_file(settings_path(&r.dir)).unwrap();
    send_status(
        &mut r,
        Status {
            phase: "not_configured".into(),
            device: "fresh".into(),
            ..Default::default()
        },
    );
    r.stub
        .send(FromSync::command_reply(id, Ok(json!({ "ok": true }))));
    assert_eq!(call.join().unwrap().unwrap(), json!({ "ok": true }));

    assert!(matches!(r.stub.next(), ToSync::Shutdown));
    assert_eq!(lock(&r.host.inner).settings, SyncSettings::default());
    assert!(!settings_path(&r.dir).exists(), "不重写设置文件");
    assert!(!IdentitySnapshot::file(&state).exists());
    let v = r.host.rpc("sync.status", &Value::Null).unwrap();
    assert_eq!(
        (&v["enabled"], &v["has_secret"], &v["joined"], &v["device"]),
        (&json!(false), &json!(false), &json!(false), &json!(""))
    );
}

/// 未启用时也能清除：临时拉起同步进程，结束后收回。
#[test]
fn clear_config_holds_the_process_while_disabled() {
    let dir = tempfile::tempdir().unwrap();
    let host = host_in(dir.path(), true, COMMAND_TIMEOUT);
    let h = host.clone();
    let call = std::thread::spawn(move || h.rpc("sync.command", &clear_args()));
    let (mut stub, id) = expect_link_command(&host, Op::ClearConfig);
    stub.send(FromSync::command_reply(id, Ok(json!({ "ok": true }))));
    assert!(call.join().unwrap().is_ok());
    assert!(matches!(stub.next(), ToSync::Shutdown));
    assert!(!lock(&host.inner).sup.wanted());
}

/// 缺确认直接拒绝，不拉起同步进程。
#[test]
fn clear_config_without_confirm_is_refused_up_front() {
    let dir = tempfile::tempdir().unwrap();
    let host = host_in(dir.path(), true, COMMAND_TIMEOUT);
    for args in [json!({}), json!({ "confirm": false })] {
        let p = json!({ "op": "clear_config", "args": args });
        assert!(host.rpc("sync.command", &p).is_err());
    }
    assert!(!lock(&host.inner).sup.wanted());
}

/// 清除进行中拒绝改设置与其他命令（排在后面的旧设置会把配置写回来）；同步进程报错时以设置文件为准。
#[test]
fn settings_changes_are_refused_while_clearing() {
    let mut r = rig();
    assert!(matches!(r.stub.next(), ToSync::Hello { .. }));
    let h = r.host.clone();
    let call = std::thread::spawn(move || h.rpc("sync.command", &clear_args()));
    let ToSync::Command { id, .. } = r.stub.next() else {
        panic!("应收到命令");
    };
    let busy = wind_sync_ipc::CLEAR_BUSY;
    let e = r
        .host
        .rpc("sync.setSettings", &json!({ "settings": webdav(true) }))
        .unwrap_err();
    assert_eq!(e.to_string(), busy);
    for op in ["set_secret", "import_link", "clear_config", "export_key"] {
        let p = json!({ "op": op, "args": { "confirm": true } });
        let e = r.host.rpc("sync.command", &p).unwrap_err();
        assert_eq!(e.to_string(), busy, "{op}");
    }
    r.stub.send(FromSync::command_reply(
        id,
        Err("正在同步，请稍后再试".into()),
    ));
    assert!(call.join().unwrap().is_err());
    assert_eq!(
        lock(&r.host.inner).settings,
        webdav(true),
        "没清成，设置照旧"
    );
    assert!(!r.host.clearing.load(Ordering::SeqCst));
}

/// 导入配置文本进行中不能清除。
#[test]
fn clear_config_is_refused_while_importing() {
    let dir = tempfile::tempdir().unwrap();
    let host = host_in(dir.path(), true, COMMAND_TIMEOUT);
    let h = host.clone();
    let call = std::thread::spawn(move || h.rpc("sync.command", &json!({ "op": "import_link" })));
    let (mut stub, id) = expect_link_command(&host, Op::ImportLink);
    let e = host.rpc("sync.command", &clear_args()).unwrap_err();
    assert_eq!(e.to_string(), wind_sync_ipc::LINK_IMPORT_BUSY);
    stub.send(FromSync::command_reply(id, Err("口令不对".into())));
    assert!(call.join().unwrap().is_err());
}

/// 存设置时去掉存储地址末尾的斜杠：同一位置只有一种写法。
#[test]
fn set_settings_strips_trailing_slash_from_storage_url() {
    let dir = tempfile::tempdir().unwrap();
    let host = host_in(dir.path(), true, COMMAND_TIMEOUT);
    let mut s = webdav(false);
    s.backend = Some(Backend::Webdav {
        url: "https://dav.example.com/x/".into(),
        user: "me".into(),
    });
    host.rpc("sync.setSettings", &json!({ "settings": s }))
        .unwrap();
    let saved = wind_sync_ipc::load_settings_file(&settings_path(&dir)).unwrap();
    assert_eq!(saved, webdav(false));
    assert_eq!(lock(&host.inner).settings, webdav(false));
}

/// 清除等回执超时：回「结果未知」但不放手，期间改设置与其他命令仍回 CLEAR_BUSY；迟到的成功回执到来后
/// 才采用默认设置并收回。
#[test]
fn slow_clear_keeps_busy_until_the_reply_then_adopts() {
    let mut r = rig_with(Some(webdav(true)), Duration::from_millis(100));
    assert!(matches!(r.stub.next(), ToSync::Hello { .. }));
    let h = r.host.clone();
    let call = std::thread::spawn(move || h.rpc("sync.command", &clear_args()));
    let ToSync::Command { id, .. } = r.stub.next() else {
        panic!("应收到命令");
    };
    assert_eq!(
        call.join().unwrap().unwrap_err().to_string(),
        wind_sync_ipc::CLEAR_UNKNOWN
    );
    let busy = wind_sync_ipc::CLEAR_BUSY;
    let e = r
        .host
        .rpc("sync.setSettings", &json!({ "settings": webdav(true) }))
        .unwrap_err();
    assert_eq!(e.to_string(), busy);
    let e = r
        .host
        .rpc("sync.command", &json!({ "op": "export_key" }))
        .unwrap_err();
    assert_eq!(e.to_string(), busy);
    assert_eq!(lock(&r.host.inner).settings, webdav(true), "没回执前不采用");

    std::fs::remove_file(settings_path(&r.dir)).unwrap();
    r.stub
        .send(FromSync::command_reply(id, Ok(json!({ "ok": true }))));
    wait_for(|| !r.host.clearing.load(Ordering::SeqCst));
    assert_eq!(lock(&r.host.inner).settings, SyncSettings::default());
    assert!(!settings_path(&r.dir).exists());
}

/// 清除中同步进程退出：设置文件已被删掉就按已清除采用，不把旧设置留在内存里等着被写回。
#[test]
fn clear_interrupted_by_exit_adopts_what_is_on_disk() {
    let r = rig_with(Some(webdav(true)), Duration::from_millis(100));
    assert!(matches!(r.stub.next(), ToSync::Hello { .. }));
    let h = r.host.clone();
    let call = std::thread::spawn(move || h.rpc("sync.command", &clear_args()));
    let ToSync::Command { .. } = r.stub.next() else {
        panic!("应收到命令");
    };
    assert!(call.join().unwrap().is_err());
    std::fs::remove_file(settings_path(&r.dir)).unwrap();
    drop(r.stub.to_core);
    wait_for(|| !r.host.clearing.load(Ordering::SeqCst));
    assert_eq!(lock(&r.host.inner).settings, SyncSettings::default());
    assert!(!settings_path(&r.dir).exists(), "不重写设置文件");
}

/// 清除不设后台等待上限：等多久都占着清除标志，直到同步进程回执。
#[test]
fn clear_holds_busy_without_a_background_deadline() {
    let mut r = rig_with(Some(webdav(true)), Duration::from_millis(50));
    let _ = r.host.import_background_wait.set(Duration::from_millis(50));
    assert!(matches!(r.stub.next(), ToSync::Hello { .. }));
    let h = r.host.clone();
    let call = std::thread::spawn(move || h.rpc("sync.command", &clear_args()));
    let ToSync::Command { id, .. } = r.stub.next() else {
        panic!("应收到命令");
    };
    assert!(call.join().unwrap().is_err());
    std::thread::sleep(Duration::from_millis(300));
    assert!(r.host.clearing.load(Ordering::SeqCst));
    assert!(lock(&r.host.inner).sup.wanted(), "不收回进程");
    r.stub.send(FromSync::command_reply(
        id,
        Err("正在同步，请稍后再试".into()),
    ));
    wait_for(|| !r.host.clearing.load(Ordering::SeqCst));
    assert_eq!(lock(&r.host.inner).settings, webdav(true));
}

/// 设置文件是更新版本写的存储类型：其余设置照常读出，只改间隔等不覆写文件，重新配置可以。
#[test]
fn unknown_backend_file_is_kept_until_reconfigured() {
    let dir = tempfile::tempdir().unwrap();
    let f = dir.path().join("state/sync/settings.toml");
    std::fs::create_dir_all(f.parent().unwrap()).unwrap();
    let text = "enabled = true\ndevice_name = \"书房\"\n[backend]\ntype = \"future_cloud\"\n";
    std::fs::write(&f, text).unwrap();
    let host = host_in(dir.path(), true, COMMAND_TIMEOUT);
    let got = host.rpc("sync.getSettings", &Value::Null).unwrap();
    assert_eq!(got["settings"]["backend"]["type"], "unknown");
    assert_eq!(got["settings"]["device_name"], "书房");

    let err = host
        .rpc(
            "sync.setSettings",
            &json!({ "settings": { "enabled": true, "interval_min": 30 } }),
        )
        .unwrap_err();
    assert_eq!(err.to_string(), wind_sync_ipc::BACKEND_UNKNOWN);
    let err = host
        .rpc("sync.setSettings", &json!({ "settings": got["settings"] }))
        .unwrap_err();
    assert_eq!(err.to_string(), wind_sync_ipc::BACKEND_UNKNOWN);
    assert_eq!(std::fs::read_to_string(&f).unwrap(), text);

    host.rpc("sync.setSettings", &json!({ "settings": webdav(true) }))
        .unwrap();
    assert_eq!(load_settings(&f), webdav(true));
}

/// 降级打开：快照里记着更新版本时的 joined=true，未启用不拉同步进程，状态也不能报已加入。
#[test]
fn unknown_backend_overrides_joined_from_snapshot() {
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path().join("state/sync");
    std::fs::create_dir_all(&state).unwrap();
    std::fs::write(
        state.join("settings.toml"),
        "enabled = false\n[backend]\ntype = \"future_cloud\"\n",
    )
    .unwrap();
    std::fs::write(
        state.join("last_status.json"),
        r#"{"has_secret":true,"joined":true,"device":"pc-1"}"#,
    )
    .unwrap();
    let host = host_in(dir.path(), true, COMMAND_TIMEOUT);
    let v = host.rpc("sync.status", &Value::Null).unwrap();
    assert_eq!(v["joined"], false, "{v}");
    assert_eq!(v["has_secret"], true);
    assert_eq!(v["device"], "pc-1");

    // 对照：认识的存储照常沿用快照
    std::fs::write(
        state.join("settings.toml"),
        "enabled = false\n[backend]\ntype = \"webdav\"\nurl = \"https://dav.example.com\"\nuser = \"u\"\n",
    )
    .unwrap();
    let host = host_in(dir.path(), true, COMMAND_TIMEOUT);
    assert_eq!(
        host.rpc("sync.status", &Value::Null).unwrap()["joined"],
        true
    );
}

// ── 启动时不该有提示的状态 ─────────────────────────────

/// 服务启动后跑几拍监护节拍、再判定一次，收集到的提示。
fn startup_notices(host: &Arc<SyncHost>) -> Vec<SyncNotice> {
    let got = Arc::new(Mutex::new(Vec::new()));
    {
        let got = got.clone();
        host.set_notify(Box::new(move |n| lock(&got).push(n)));
    }
    for _ in 0..5 {
        host.tick(Instant::now());
    }
    host.pump();
    lock(&got).clone()
}

#[test]
fn never_configured_starts_silently() {
    let dir = tempfile::tempdir().unwrap();
    let host = host_in(dir.path(), true, COMMAND_TIMEOUT);
    assert!(startup_notices(&host).is_empty());
    assert!(lock(&host.inner).link.is_none());
}

#[test]
fn leftover_config_while_disabled_starts_silently() {
    let dir = tempfile::tempdir().unwrap();
    save_settings(&dir.path().join("state/sync/settings.toml"), &webdav(false)).unwrap();
    write_snapshot(
        dir.path(),
        r#"{"has_secret":true,"joined":true,"device":"pc"}"#,
    );
    let host = host_in(dir.path(), true, COMMAND_TIMEOUT);
    assert!(startup_notices(&host).is_empty());
    assert_eq!(phase(&host), "disabled");
}

#[test]
fn not_installed_starts_silently() {
    let dir = tempfile::tempdir().unwrap();
    save_settings(&dir.path().join("state/sync/settings.toml"), &webdav(true)).unwrap();
    write_snapshot(dir.path(), r#"{"has_secret":true,"joined":true}"#);
    let host = host_in(dir.path(), false, COMMAND_TIMEOUT);
    assert!(startup_notices(&host).is_empty());
    assert_eq!(phase(&host), "not_installed");
}

/// 降级打开更新版本的配置：同步进程报未知存储类型的错误，快照里还记着 joined=true。
#[test]
fn unknown_backend_starts_silently() {
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path().join("state/sync");
    std::fs::create_dir_all(&state).unwrap();
    std::fs::write(
        state.join("settings.toml"),
        "enabled = true\n[backend]\ntype = \"future_cloud\"\n",
    )
    .unwrap();
    write_snapshot(dir.path(), r#"{"has_secret":true,"joined":true}"#);
    let mut r = rig_in(dir, COMMAND_TIMEOUT);
    let mut s = round_status("error", 0, None);
    s.last_error = Some(wind_sync_ipc::BACKEND_UNKNOWN.into());
    send_status(&mut r, s);
    let mut s = round_status("error", 1, fail_round(wind_sync_ipc::BACKEND_UNKNOWN));
    s.last_error = Some(wind_sync_ipc::BACKEND_UNKNOWN.into());
    send_status(&mut r, s);
    assert!(notices(&r).is_empty(), "{:?}", notices(&r));
}

#[test]
fn unknown_backend_trip_is_silent() {
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path().join("state/sync");
    std::fs::create_dir_all(&state).unwrap();
    std::fs::write(
        state.join("settings.toml"),
        "enabled = true\n[backend]\ntype = \"future_cloud\"\n",
    )
    .unwrap();
    write_snapshot(dir.path(), r#"{"has_secret":true,"joined":true}"#);
    let (host, got) = tripping_host(dir.path());
    for _ in 0..5 {
        host.tick(Instant::now());
    }
    assert_eq!(phase(&host), "error");
    assert!(lock(&got).is_empty(), "{:?}", lock(&got));
}

/// 启用了但还没配完（没存储、没口令、待确认身份）：同步进程不跑轮，也不该有提示。
#[test]
fn enabled_but_not_set_up_starts_silently() {
    for st in [
        Status {
            phase: "not_configured".into(),
            ..Default::default()
        },
        Status {
            phase: "needs_setup".into(),
            ..Default::default()
        },
        Status {
            phase: "idle".into(),
            has_secret: true,
            joined: true,
            needs_identity: true,
            ..Default::default()
        },
    ] {
        let mut r = rig();
        send_status(&mut r, st.clone());
        assert!(notices(&r).is_empty(), "{st:?}: {:?}", notices(&r));
    }
}

/// 启用但未加入时同步进程反复退出：不提示，设置页会显示。
#[test]
fn trip_before_joining_is_silent() {
    let dir = tempfile::tempdir().unwrap();
    save_settings(&dir.path().join("state/sync/settings.toml"), &webdav(true)).unwrap();
    let (host, got) = tripping_host(dir.path());
    for _ in 0..5 {
        host.tick(Instant::now());
    }
    assert_eq!(phase(&host), "error");
    assert!(lock(&got).is_empty(), "{:?}", lock(&got));
}

/// 换了存储、还没在新位置建库或加入：后台轮报「远端还没有同步库」不弹，设置页照常显示。
#[test]
fn background_failure_before_joining_is_silent() {
    let mut r = rig();
    let unjoined = |phase: &str, round, last| Status {
        joined: false,
        ..round_status(phase, round, last)
    };
    send_status(&mut r, unjoined("idle", 0, None));
    send_status(&mut r, unjoined("syncing", 0, None));
    let mut s = unjoined("error", 1, fail_round("远端还没有同步库"));
    s.last_error = Some("远端还没有同步库".into());
    send_status(&mut r, s);
    assert!(notices(&r).is_empty(), "{:?}", notices(&r));

    // 建库后的轮次照常提示
    send_status(&mut r, round_status("idle", 2, ok_round(0, 1)));
    send_status(&mut r, round_status("error", 3, fail_round("网络不通")));
    assert_eq!(
        notices(&r),
        vec![SyncNotice::BackgroundFailed("网络不通".into())]
    );
}

/// 已加入的本机这一轮发现远端库没了：结果状态里 joined 已作废，按轮前的已加入照常提示。
#[test]
fn failure_that_invalidates_joining_still_notifies() {
    let mut r = rig();
    send_status(&mut r, round_status("idle", 0, None));
    let s = Status {
        joined: false,
        ..round_status("error", 1, fail_round("远端还没有同步库"))
    };
    send_status(&mut r, s);
    assert_eq!(
        notices(&r),
        vec![SyncNotice::BackgroundFailed("远端还没有同步库".into())]
    );
}

/// 主动「立即同步」不受已加入限制：结果照常提示。
#[test]
fn active_sync_result_notifies_even_before_joining() {
    let mut r = rig();
    let _hello = r.stub.next();
    run_active(&mut r, Ok(json!({ "queued": true, "ticket": 1 })));
    let s = Status {
        joined: false,
        ..round_status("error", 1, fail_round("远端还没有同步库"))
    };
    send_status(&mut r, s);
    assert_eq!(
        notices(&r),
        vec![SyncNotice::Failed("远端还没有同步库".into())]
    );
}

/// 发 `login_start` 并让桩回执，返回桩。
fn start_login(host: &Arc<SyncHost>) -> Stub {
    let h = host.clone();
    let call = std::thread::spawn(move || {
        h.rpc(
            "sync.command",
            &json!({ "op": "login_start", "args": { "method": "browser" } }),
        )
    });
    let (mut stub, id) = expect_link_command(host, Op::LoginStart);
    stub.send(FromSync::command_reply(
        id,
        Ok(json!({ "url": "https://x" })),
    ));
    assert!(call.join().unwrap().is_ok());
    assert!(lock(&host.inner).sup.wanted(), "登录期间保活");
    stub
}

fn login_status(state: &str) -> Status {
    Status {
        login: Some(wind_sync_ipc::LoginStatus {
            state: state.into(),
            ..Default::default()
        }),
        ..Default::default()
    }
}

/// 未启用时 `login_start` 拉起同步进程并保活，到下一次改设置或取消登录才放。
#[test]
fn login_start_holds_process_until_settings() {
    let dir = tempfile::tempdir().unwrap();
    let host = host_in(dir.path(), true, COMMAND_TIMEOUT);
    assert!(!lock(&host.inner).sup.wanted());

    let stub = start_login(&host);
    host.rpc("sync.setSettings", &json!({ "settings": webdav(false) }))
        .unwrap();
    assert!(matches!(stub.next(), ToSync::Settings(_)));
    assert!(matches!(stub.next(), ToSync::Shutdown));
    assert!(!lock(&host.inner).sup.wanted(), "改设置后放掉保活");
    assert_eq!(lock(&host.inner).holds, 0);

    let stub = start_login(&host);
    let h = host.clone();
    let call = std::thread::spawn(move || h.rpc("sync.command", &json!({ "op": "login_cancel" })));
    let ToSync::Command { id, op, .. } = stub.next() else {
        panic!("应收到命令");
    };
    assert_eq!(op, Op::LoginCancel);
    let mut stub = stub;
    stub.send(FromSync::command_reply(id, Ok(json!({ "ok": true }))));
    assert!(call.join().unwrap().is_ok());
    assert!(matches!(stub.next(), ToSync::Shutdown));
    assert!(!lock(&host.inner).sup.wanted(), "取消登录后放掉保活");
    assert_eq!(lock(&host.inner).holds, 0);
}

/// 登录一开始就失败（如解析不了域名）：同步进程先报出错状态，等着的 `login_start` 要带上这条错误，
/// 不能被收回进程时的「同步已停用」盖住。
#[test]
fn pending_login_fails_with_login_error_not_generic_stop() {
    let dir = tempfile::tempdir().unwrap();
    let host = host_in(dir.path(), true, COMMAND_TIMEOUT);
    let h = host.clone();
    let call = std::thread::spawn(move || {
        h.rpc(
            "sync.command",
            &json!({ "op": "login_start", "args": { "method": "browser" } }),
        )
    });
    let (mut stub, _id) = expect_link_command(&host, Op::LoginStart);
    let mut st = login_status("error");
    st.login.as_mut().unwrap().error = "Dns Failed: 不知道这样的主机".into();
    stub.send(FromSync::Status(st));
    let e = call.join().unwrap().unwrap_err().to_string();
    assert!(e.contains("Dns Failed"), "应带真实错误: {e}");
    assert!(!e.contains("同步已停用"), "{e}");
}

/// 登录报错、超过保活上限、转发失败都放掉保活；再次登录不重复计数。
#[test]
fn login_hold_released_on_error_timeout_or_failure() {
    let dir = tempfile::tempdir().unwrap();
    let host = host_in(dir.path(), true, COMMAND_TIMEOUT);

    // 登录报错：等待中 → 出错时放掉；出错状态之后再来的帧不重复放
    let mut stub = start_login(&host);
    stub.send(FromSync::Status(login_status("waiting")));
    wait_for(|| lock(&host.inner).status.login.is_some());
    assert!(lock(&host.inner).sup.wanted());
    stub.send(FromSync::Status(login_status("error")));
    assert!(matches!(stub.next(), ToSync::Shutdown));
    assert_eq!(lock(&host.inner).holds, 0);

    // 超时：登录两次也只占一份保活，十分钟后放掉
    let mut stub = start_login(&host);
    let h = host.clone();
    let call = std::thread::spawn(move || {
        h.rpc(
            "sync.command",
            &json!({ "op": "login_start", "args": { "method": "device" } }),
        )
    });
    let ToSync::Command { id, .. } = stub.next() else {
        panic!("应收到命令");
    };
    stub.send(FromSync::command_reply(id, Ok(json!({ "user_code": "A" }))));
    assert!(call.join().unwrap().is_ok());
    assert_eq!(lock(&host.inner).holds, 1);
    host.expire_login_hold(Instant::now() + LOGIN_HOLD_MAX - Duration::from_secs(5));
    assert_eq!(lock(&host.inner).holds, 1, "未到上限");
    host.expire_login_hold(Instant::now() + LOGIN_HOLD_MAX + Duration::from_secs(1));
    assert_eq!(lock(&host.inner).holds, 0);
    assert!(matches!(stub.next(), ToSync::Shutdown));

    // 转发失败（同步进程没装）：不留保活
    let host = host_in(dir.path(), false, COMMAND_TIMEOUT);
    let e = host.rpc(
        "sync.command",
        &json!({ "op": "login_start", "args": { "method": "browser" } }),
    );
    assert!(e.is_err());
    assert_eq!(lock(&host.inner).holds, 0);
    assert!(lock(&host.inner).login_hold.is_none());
}

/// 还在等授权时改设置不放保活；登录成功后改设置才放。
#[test]
fn settings_keep_login_hold_while_waiting() {
    let dir = tempfile::tempdir().unwrap();
    let host = host_in(dir.path(), true, COMMAND_TIMEOUT);
    let mut stub = start_login(&host);
    stub.send(FromSync::Status(login_status("waiting")));
    wait_for(|| lock(&host.inner).status.login.is_some());
    host.rpc("sync.setSettings", &json!({ "settings": webdav(false) }))
        .unwrap();
    assert!(matches!(stub.next(), ToSync::Settings(_)));
    assert_eq!(lock(&host.inner).holds, 1, "等授权时不放");
    assert!(lock(&host.inner).sup.wanted());

    stub.send(FromSync::Status(login_status("ok")));
    wait_for(|| {
        lock(&host.inner)
            .status
            .login
            .as_ref()
            .is_some_and(|l| l.state == "ok")
    });
    host.rpc("sync.setSettings", &json!({ "settings": webdav(false) }))
        .unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(lock(&host.inner).holds, 0, "登录完成后改设置放掉");
}

/// 登录转为成功时保活重新计时：令牌在同步进程里等设置切过去，不能按登录开始的时刻过期。
#[test]
fn login_hold_restarts_when_login_ok() {
    let dir = tempfile::tempdir().unwrap();
    let host = host_in(dir.path(), true, COMMAND_TIMEOUT);
    let mut stub = start_login(&host);
    lock(&host.inner).login_hold = Some(Instant::now() - Duration::from_secs(9 * 60));
    stub.send(FromSync::Status(login_status("ok")));
    wait_for(|| lock(&host.inner).status.login.is_some());
    host.expire_login_hold(Instant::now() + Duration::from_secs(2 * 60));
    assert_eq!(lock(&host.inner).holds, 1, "从成功时刻重新计时");
    host.expire_login_hold(Instant::now() + LOGIN_HOLD_MAX + Duration::from_secs(1));
    assert_eq!(lock(&host.inner).holds, 0);
}

/// 链路换代（同步进程退出）放掉保活。
#[test]
fn login_hold_released_when_link_closes() {
    let dir = tempfile::tempdir().unwrap();
    let host = host_in(dir.path(), true, COMMAND_TIMEOUT);
    let stub = start_login(&host);
    drop(stub);
    wait_for(|| lock(&host.inner).holds == 0);
    assert!(!lock(&host.inner).sup.wanted());
}

/// 只开剪贴板、不配存储。
fn clip_only() -> SyncSettings {
    SyncSettings {
        enabled: true,
        clip: wind_sync_ipc::ClipSettings {
            enabled: true,
            ..Default::default()
        },
        ..Default::default()
    }
}

fn clip_msg(id: &str, text: &str) -> FromSync {
    clip_msg_written(id, text, false)
}

fn clip_msg_written(id: &str, text: &str, written: bool) -> FromSync {
    FromSync::ClipReceived {
        from_name: "手机".into(),
        from_dev: "d2".into(),
        id: id.into(),
        text: text.into(),
        written,
    }
}

/// 收到的剪贴板交给 core 的历史钩子：按序、不合并，带上设备名。
fn rig_with_clip_hook(settings: SyncSettings) -> (Rig, Arc<Mutex<Vec<ClipEvent>>>) {
    let r = rig_with(Some(settings), COMMAND_TIMEOUT);
    let got = Arc::new(Mutex::new(Vec::new()));
    {
        let got = got.clone();
        r.host.set_clip_hook(Box::new(move |e| {
            let mut g = lock(&got);
            // 同 core 的历史：同 id 已有即不算新的
            let fresh = match &e {
                ClipEvent::Received(c) => !g
                    .iter()
                    .any(|x| matches!(x, ClipEvent::Received(o) if o.id == c.id)),
                _ => true,
            };
            g.push(e);
            fresh
        }));
    }
    (r, got)
}

fn without_switch(got: &Mutex<Vec<ClipEvent>>) -> Vec<ClipEvent> {
    lock(got)
        .iter()
        .filter(|e| !matches!(e, ClipEvent::Switch(_)))
        .cloned()
        .collect()
}

fn switches(got: &Mutex<Vec<ClipEvent>>) -> Vec<bool> {
    lock(got)
        .iter()
        .filter_map(|e| match e {
            ClipEvent::Switch(on) => Some(*on),
            _ => None,
        })
        .collect()
}

/// 同一条重复送到（补发、同步进程重启后去重表为空）：core 认出是旧的，不再提示。
#[test]
fn duplicate_clip_is_not_toasted_again() {
    let (mut r, got) = rig_with_clip_hook(clip_only());
    let base = Instant::now();
    let offset = Arc::new(Mutex::new(Duration::ZERO));
    {
        let offset = offset.clone();
        r.host.set_clock(Box::new(move || base + *lock(&offset)));
    }
    r.stub.send(clip_msg("a", "账号"));
    flush(&mut r);
    assert_eq!(clip_notices(&r).len(), 1);
    *lock(&offset) = CLIP_TOAST_MERGE + Duration::from_millis(1);
    r.stub.send(clip_msg("a", "账号"));
    flush(&mut r);
    assert_eq!(clip_notices(&r).len(), 1, "重复的不再提示");
    assert_eq!(received_entries(&got).len(), 2, "照样交给 core 去重");
}

/// 剪贴板开关告知 core（只用来选空历史时的提示措辞）：接上时一次，之后每次变化一次。
#[test]
fn clip_switch_is_told_to_core() {
    let (r, got) = rig_with_clip_hook(webdav(true));
    assert_eq!(switches(&got), [false]);
    let on = SyncSettings {
        clip: wind_sync_ipc::ClipSettings {
            enabled: true,
            ..Default::default()
        },
        ..webdav(true)
    };
    r.host
        .rpc("sync.setSettings", &json!({ "settings": on }))
        .unwrap();
    r.host
        .rpc("sync.setSettings", &json!({ "settings": webdav(true) }))
        .unwrap();
    assert_eq!(switches(&got), [false, true, false]);
}

fn received_entries(got: &Mutex<Vec<ClipEvent>>) -> Vec<ClipEntry> {
    lock(got)
        .iter()
        .filter_map(|e| match e {
            ClipEvent::Received(c) => Some(c.clone()),
            ClipEvent::Cleared | ClipEvent::Switch(_) => None,
        })
        .collect()
}

/// 发一条白名单请求并等它的回复：读线程按序处理，回复到了说明前面的消息都已处理完。
fn flush(r: &mut Rig) {
    r.stub.send(FromSync::Request {
        id: 99,
        method: "dict.reload".into(),
        params: json!({}),
    });
    loop {
        if let ToSync::Reply { id: 99, .. } = r.stub.next() {
            break;
        }
    }
}

fn clip_notices(r: &Rig) -> Vec<SyncNotice> {
    notices(r)
        .into_iter()
        .filter(|n| matches!(n, SyncNotice::ClipReceived { .. }))
        .collect()
}

#[test]
fn received_clips_reach_core_history_in_order() {
    let (mut r, got) = rig_with_clip_hook(clip_only());
    r.stub.send(clip_msg("a", "账号"));
    r.stub.send(clip_msg("b", "密码"));
    flush(&mut r);
    let got = received_entries(&got);
    let texts: Vec<_> = got.iter().map(|e| e.text.as_str()).collect();
    assert_eq!(texts, ["账号", "密码"]);
    assert_eq!(got[0].id, "a");
    assert_eq!(got[0].from_name.as_deref(), Some("手机"));
}

#[test]
fn received_clips_are_dropped_while_clip_is_disabled() {
    // 文件同步开着、剪贴板关着
    let (mut r, got) = rig_with_clip_hook(webdav(true));
    r.stub.send(clip_msg("a", "账号"));
    flush(&mut r);
    assert!(without_switch(&got).is_empty(), "剪贴板同步关着时不收");
    assert!(clip_notices(&r).is_empty(), "关着时不提示");
}

/// 收到时提示一次去哪儿取；提示不含正文；短时间内连到的几条只提示一次。
#[test]
fn received_clip_toast_is_merged_and_never_shows_text() {
    let (mut r, _got) = rig_with_clip_hook(clip_only());
    let base = Instant::now();
    let offset = Arc::new(Mutex::new(Duration::ZERO));
    {
        let offset = offset.clone();
        r.host.set_clock(Box::new(move || base + *lock(&offset)));
    }
    r.stub.send(clip_msg("a", "secret-account"));
    r.stub.send(clip_msg("b", "secret-password"));
    flush(&mut r);
    let shown = clip_notices(&r);
    assert_eq!(shown.len(), 1, "连发两条只提示一次: {shown:?}");
    let text = notice_text(&shown[0]);
    assert!(text.contains("手机") && text.contains("cojt"), "{text}");
    assert!(!text.contains("secret"), "提示不得带正文: {text}");

    *lock(&offset) = CLIP_TOAST_MERGE + Duration::from_millis(1);
    r.stub.send(clip_msg("c", "secret-later"));
    flush(&mut r);
    assert_eq!(clip_notices(&r).len(), 2, "隔开之后再到的另提示");
}

/// 取图等回执的外层超时长于内层取图总时限的上限：内层到时就不写剪贴板，外层不会先放弃。
#[test]
fn clip_fetch_outer_timeout_outlasts_inner_deadline() {
    assert!(CLIP_FETCH_TIMEOUT > wind_sync_ipc::CLIP_FETCH_MAX);
    assert!(CLIP_FETCH_TIMEOUT > wind_sync_ipc::clip_fetch_deadline(u64::MAX));
}

/// 收到提示的文案：提示方式 × 自动写入 × 文字 / 图片。
#[test]
fn clip_received_text_matrix() {
    use notices::clip_received_text as t;
    // 完整：自动写入时不再提 cojt
    assert_eq!(
        t("书房", false, false, true),
        "收到来自 书房 的剪贴板，已写入系统剪贴板，可直接粘贴"
    );
    assert_eq!(
        t("书房", false, false, false),
        "收到来自 书房 的剪贴板，输入 cojt 上屏"
    );
    // 图片从不自动写入
    assert_eq!(
        t("书房", true, false, false),
        "收到来自 书房 的图片，输入 cojt 取用"
    );
    assert_eq!(
        t("书房", true, false, true),
        "收到来自 书房 的图片，输入 cojt 取用"
    );
    // 简短：只说来源
    for w in [false, true] {
        assert_eq!(t("书房", false, true, w), "收到来自 书房 的剪贴板");
        assert_eq!(t("书房", true, true, w), "收到来自 书房 的图片");
    }
}

fn clip_with(notify: wind_sync_ipc::ClipNotify, auto_write: bool) -> SyncSettings {
    let mut s = clip_only();
    s.clip.notify = notify;
    s.clip.auto_write = auto_write;
    s
}

/// 提示方式按设置：关闭时不弹，但内容照样进 core 历史；简短 / 自动写入改变文案。
#[test]
fn received_clip_toast_follows_notify_setting() {
    use wind_sync_ipc::ClipNotify;
    let (mut r, got) = rig_with_clip_hook(clip_with(ClipNotify::Off, false));
    r.stub.send(clip_msg("a", "账号"));
    r.stub.send(image_offer("img-1", 2048));
    flush(&mut r);
    assert_eq!(received_entries(&got).len(), 2, "关掉提示也照样收");
    assert!(clip_notices(&r).is_empty(), "关掉提示后不弹");

    let (mut r, _got) = rig_with_clip_hook(clip_with(ClipNotify::Brief, true));
    r.stub.send(clip_msg("a", "账号"));
    flush(&mut r);
    let shown = clip_notices(&r);
    assert_eq!(notice_text(&shown[0]), "收到来自 手机 的剪贴板");

    let (mut r, _got) = rig_with_clip_hook(clip_with(ClipNotify::Full, true));
    r.stub.send(clip_msg_written("a", "账号", true));
    flush(&mut r);
    let shown = clip_notices(&r);
    assert_eq!(
        notice_text(&shown[0]),
        "收到来自 手机 的剪贴板，已写入系统剪贴板，可直接粘贴"
    );
}

/// 开了自动写入但同步进程没写成（无 DISPLAY 等）：提示退回「输入 cojt 上屏」，不说已写入。
#[test]
fn failed_auto_write_toast_falls_back_to_cojt() {
    use wind_sync_ipc::ClipNotify;
    let (mut r, _got) = rig_with_clip_hook(clip_with(ClipNotify::Full, true));
    r.stub.send(clip_msg_written("a", "账号", false));
    flush(&mut r);
    let shown = clip_notices(&r);
    assert_eq!(
        notice_text(&shown[0]),
        "收到来自 手机 的剪贴板，输入 cojt 上屏"
    );
}

/// 关掉剪贴板同步：通知 core 清空内存历史；文件同步的启停不受影响。
#[test]
fn turning_clip_off_clears_core_history() {
    let (r, got) = rig_with_clip_hook(SyncSettings {
        clip: wind_sync_ipc::ClipSettings {
            enabled: true,
            ..Default::default()
        },
        ..webdav(true)
    });
    r.host
        .rpc("sync.setSettings", &json!({ "settings": webdav(true) }))
        .unwrap();
    assert_eq!(without_switch(&got), vec![ClipEvent::Cleared]);
    // 再存一次同样的设置不再重复清
    r.host
        .rpc("sync.setSettings", &json!({ "settings": webdav(true) }))
        .unwrap();
    assert_eq!(without_switch(&got).len(), 1);
}

fn with_clip(text: bool, files: bool) -> SyncSettings {
    SyncSettings {
        clip: wind_sync_ipc::ClipSettings {
            enabled: true,
            text,
            files,
            ..Default::default()
        },
        ..webdav(true)
    }
}

/// 只关「同步剪贴板」子开关：告知 core 关掉并清历史、收到的剪贴板与图片预告丢弃，再开则恢复。
#[test]
fn text_switch_off_clears_history_and_drops_incoming() {
    let (mut r, got) = rig_with_clip_hook(with_clip(true, true));
    r.host
        .rpc(
            "sync.setSettings",
            &json!({ "settings": with_clip(false, true) }),
        )
        .unwrap();
    assert_eq!(switches(&got), [true, false]);
    assert_eq!(without_switch(&got), vec![ClipEvent::Cleared]);
    r.stub.send(clip_msg("a", "不该收"));
    r.stub.send(image_offer("img-1", 10));
    flush(&mut r);
    assert!(received_entries(&got).is_empty());
    r.host
        .rpc(
            "sync.setSettings",
            &json!({ "settings": with_clip(true, true) }),
        )
        .unwrap();
    assert_eq!(switches(&got), [true, false, true]);
    r.stub.send(clip_msg("b", "恢复"));
    flush(&mut r);
    assert_eq!(received_entries(&got).len(), 1);
}

/// 只关「文件互传」子开关：不影响 core 侧的剪贴板（不切换、不清历史、照常收）。
#[test]
fn files_switch_off_leaves_clip_candidates_alone() {
    let (mut r, got) = rig_with_clip_hook(with_clip(true, true));
    r.host
        .rpc(
            "sync.setSettings",
            &json!({ "settings": with_clip(true, false) }),
        )
        .unwrap();
    assert_eq!(switches(&got), [true]);
    assert!(without_switch(&got).is_empty());
    r.stub.send(clip_msg("a", "照常收"));
    flush(&mut r);
    assert_eq!(received_entries(&got).len(), 1);
}

fn image_offer(id: &str, size: u32) -> FromSync {
    FromSync::ClipImageOffer {
        from_dev: "d2".into(),
        from_name: "书房".into(),
        id: id.into(),
        size,
        thumb_png: vec![0x89, b'P'],
    }
}

/// 收到的图片预告进 core 历史（带大小、不带正文），同样提示去 `cojt` 取；关着时丢弃。
#[test]
fn received_image_offer_reaches_core_as_image_entry() {
    let (mut r, got) = rig_with_clip_hook(clip_only());
    r.stub.send(image_offer("img-1", 2048));
    flush(&mut r);
    let got = received_entries(&got);
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].id, "img-1");
    assert!(got[0].text.is_empty());
    assert_eq!(
        got[0].image,
        Some(ClipImage {
            from_dev: "d2".into(),
            size: 2048
        })
    );
    let shown = clip_notices(&r);
    assert_eq!(shown.len(), 1);
    assert_eq!(
        notice_text(&shown[0]),
        "收到来自 书房 的图片，输入 cojt 取用"
    );

    let (mut r, got) = rig_with_clip_hook(webdav(true));
    r.stub.send(image_offer("img-2", 10));
    flush(&mut r);
    assert!(without_switch(&got).is_empty());
}

/// 同步进程的图片提示原样成为 toast。
#[test]
fn clip_image_notices_become_toasts() {
    let (mut r, _got) = rig_with_clip_hook(clip_only());
    r.stub.send(FromSync::ClipNotice {
        kind: wind_sync_ipc::ClipNotice::ImageLanOnly,
    });
    r.stub.send(FromSync::ClipNotice {
        kind: wind_sync_ipc::ClipNotice::ImageTooLarge { max_mb: 4 },
    });
    r.stub.send(FromSync::ClipNotice {
        kind: wind_sync_ipc::ClipNotice::IdConflict,
    });
    r.stub.send(FromSync::ClipNotice {
        kind: wind_sync_ipc::ClipNotice::IncomingTooLarge { max_mb: 30 },
    });
    flush(&mut r);
    let texts: Vec<String> = notices(&r).iter().map(notice_text).collect();
    assert_eq!(
        texts,
        [
            "图片仅在同一局域网内同步",
            "图片超过 4 MB，未同步",
            wind_sync_ipc::ID_CONFLICT_TEXT,
            "收到的图片超过本机上限 30 MB，未接收"
        ]
    );
}

/// 选中图片：转成 `clip_fetch_image{id}` 发给同步进程，不阻塞调用方；结果成为 toast。
#[test]
fn fetch_clip_image_forwards_and_toasts_result() {
    let (mut r, _got) = rig_with_clip_hook(clip_only());
    for (reply, want) in [
        (Ok(json!({ "ok": true, "size": 10 })), "图片已放入剪贴板"),
        (
            Err("对方设备不在线".to_string()),
            "图片获取失败：对方设备不在线",
        ),
    ] {
        let before = notices(&r).len();
        let t = Instant::now();
        r.host.fetch_clip_image("img-1");
        assert!(t.elapsed() < Duration::from_millis(500), "不阻塞按键线程");
        let (id, op, args) = loop {
            if let ToSync::Command { id, op, args } = r.stub.next() {
                break (id, op, args);
            }
        };
        assert_eq!(op, Op::ClipFetchImage);
        assert_eq!(args, json!({ "id": "img-1" }));
        r.stub.send(FromSync::command_reply(id, reply));
        wait_for(|| notices(&r).len() > before);
        let text = notice_text(&notices(&r)[before]);
        assert!(text.starts_with(want), "{text}");
    }
}

fn transfer_done(id: &str, to_clipboard: bool) -> FromSync {
    FromSync::TransferDone {
        id: id.into(),
        from_name: "手机".into(),
        name: if to_clipboard {
            "文本.txt"
        } else {
            "图片.jpg"
        }
        .into(),
        size: 10,
        kind: if to_clipboard {
            wind_sync_ipc::TransferKind::Text
        } else {
            wind_sync_ipc::TransferKind::Image
        },
        path: if to_clipboard {
            String::new()
        } else {
            "/home/u/下载/清风接收/图片.jpg".into()
        },
        to_clipboard,
    }
}

/// 互传收妥 / 失败成为提示，不进 core 剪贴板历史（不出 cojt 候选、不取图）；提示关掉时收妥不弹，失败照弹。
#[test]
fn transfer_results_become_toasts_not_clip_entries() {
    use wind_sync_ipc::ClipNotify;
    let (mut r, got) = rig_with_clip_hook(clip_only());
    r.stub.send(transfer_done("t1", false));
    r.stub.send(transfer_done("t2", true));
    r.stub.send(FromSync::TransferFailed {
        from_name: "手机".into(),
        reason: "对方发来的内容与预告不符".into(),
    });
    flush(&mut r);
    assert!(received_entries(&got).is_empty(), "互传不进 cojt");
    let texts: Vec<String> = notices(&r).iter().map(notice_text).collect();
    assert_eq!(
        texts,
        [
            "已收到 图片.jpg，保存在 清风接收",
            "已收到文本，已放入剪贴板",
            "接收失败：对方发来的内容与预告不符"
        ]
    );

    let (mut r, got) = rig_with_clip_hook(clip_with(ClipNotify::Off, false));
    r.stub.send(transfer_done("t1", false));
    r.stub.send(FromSync::TransferFailed {
        from_name: "手机".into(),
        reason: "无法使用接收目录".into(),
    });
    flush(&mut r);
    assert!(received_entries(&got).is_empty());
    let texts: Vec<String> = notices(&r).iter().map(notice_text).collect();
    assert_eq!(texts, ["接收失败：无法使用接收目录"]);
}

// ── 互传文件：命令转发、待确认提示与拉起、传输列表 ──

const TRANSFER_OPS: [&str; 6] = [
    "transfer_accept",
    "transfer_reject",
    "transfer_cancel",
    "transfer_list",
    "transfer_send",
    "transfer_clear",
];

fn transfer_pending(id: &str, risky: bool) -> FromSync {
    transfer_pending_from(id, risky, "手机", "dev-phone")
}

fn transfer_pending_from(id: &str, risky: bool, name: &str, key: &str) -> FromSync {
    FromSync::TransferPending {
        id: id.into(),
        from_name: name.into(),
        from_key: key.into(),
        name: "相册.zip".into(),
        size: 30 << 20,
        kind: wind_sync_ipc::TransferKind::File,
        expires_at_ms: 1_000,
        risky,
    }
}

/// 造一个记录拉起的 rig：提示设为关，证明待确认照样提示。
fn rig_with_launch() -> (Rig, Arc<Mutex<Vec<String>>>) {
    let r = rig_with(
        Some(clip_with(wind_sync_ipc::ClipNotify::Off, false)),
        COMMAND_TIMEOUT,
    );
    let launched = Arc::new(Mutex::new(Vec::new()));
    {
        let launched = launched.clone();
        r.host
            .set_transfer_open_hook(Box::new(move |id| lock(&launched).push(id.to_string())));
    }
    (r, launched)
}

/// 收到 `dict.reload` 回执前到桩的帧里不能有命令。
#[cfg(not(feature = "any-file"))]
fn assert_no_command_forwarded(r: &mut Rig) {
    r.stub.send(FromSync::Request {
        id: 99,
        method: "dict.reload".into(),
        params: json!({}),
    });
    loop {
        match r.stub.next() {
            ToSync::Reply { id: 99, .. } => break,
            ToSync::Command { op, .. } => panic!("不该转给同步进程: {op:?}"),
            _ => {}
        }
    }
}

#[cfg(not(feature = "any-file"))]
#[test]
fn transfer_ops_are_disabled_without_feature() {
    let mut r = rig_with(Some(clip_only()), COMMAND_TIMEOUT);
    for op in TRANSFER_OPS {
        let e = r
            .host
            .rpc("sync.command", &json!({ "op": op, "args": { "id": "x" } }))
            .unwrap_err();
        assert_eq!(e.to_string(), wind_sync_ipc::TRANSFER_DISABLED, "{op}");
    }
    assert_no_command_forwarded(&mut r);
}

#[cfg(feature = "any-file")]
#[test]
fn transfer_ops_are_forwarded_with_feature() {
    let mut r = rig_with(Some(clip_only()), COMMAND_TIMEOUT);
    for (name, want) in TRANSFER_OPS.iter().zip([
        Op::TransferAccept,
        Op::TransferReject,
        Op::TransferCancel,
        Op::TransferList,
        Op::TransferSend,
        Op::TransferClear,
    ]) {
        let h = r.host.clone();
        let name = name.to_string();
        let call = std::thread::spawn(move || {
            h.rpc(
                "sync.command",
                &json!({ "op": name, "args": { "id": "x" } }),
            )
        });
        loop {
            if let ToSync::Command { id, op, args } = r.stub.next() {
                assert_eq!(op, want);
                assert_eq!(args, json!({ "id": "x" }));
                r.stub
                    .send(FromSync::command_reply(id, Ok(json!({ "ok": true }))));
                break;
            }
        }
        assert_eq!(call.join().unwrap().unwrap(), json!({ "ok": true }));
    }
}

#[cfg(not(feature = "any-file"))]
#[test]
fn pending_is_ignored_without_feature() {
    let (mut r, launched) = rig_with_launch();
    r.stub.send(transfer_pending("pc-1-1-0a1f", false));
    flush(&mut r);
    assert!(notices(&r).is_empty());
    assert!(lock(&launched).is_empty());
    let st = r.host.rpc("sync.status", &Value::Null).unwrap();
    assert!(st.get("transfers").is_none(), "开关关时状态里没有传输列表");
}

#[cfg(feature = "any-file")]
#[test]
fn pending_toasts_and_launches_once_per_id() {
    let (mut r, launched) = rig_with_launch();
    let base = Instant::now();
    let offset = Arc::new(Mutex::new(Duration::ZERO));
    {
        let offset = offset.clone();
        r.host.set_clock(Box::new(move || base + *lock(&offset)));
    }
    r.stub.send(transfer_pending("pc-1-1-0a1f", false));
    // 重复预告：不再提示、不再拉起
    r.stub.send(transfer_pending("pc-1-1-0a1f", false));
    flush(&mut r);
    // 隔开限频的间隔
    *lock(&offset) = Duration::from_secs(6);
    r.stub.send(transfer_pending("pc-1-2-0b2e", true));
    // id 不能放进命令行：只提示
    r.stub.send(transfer_pending("a b --page x", false));
    flush(&mut r);
    assert_eq!(*lock(&launched), ["pc-1-1-0a1f", "pc-1-2-0b2e"]);
    let texts: Vec<String> = notices(&r).iter().map(notice_text).collect();
    assert_eq!(
        texts,
        [
            "手机 要发送 相册.zip（30.0 MB）",
            "手机 要发送 相册.zip（30.0 MB），可能是可执行文件，请确认来源",
            "手机 要发送 相册.zip（30.0 MB）",
        ]
    );
}

#[cfg(feature = "any-file")]
#[test]
fn status_carries_transfer_list_and_broadcasts_changes() {
    let (mut r, _launched) = rig_with_launch();
    let _hello = r.stub.next();
    r.stub.send(transfer_pending("t1", false));
    r.stub.send(FromSync::TransferState {
        id: "t2".into(),
        state: wind_sync_ipc::TransferState::Active,
        reason: None,
        name: "说明.pdf".into(),
        size: 100,
        peer: "电脑".into(),
        dir: wind_sync_ipc::Direction::Out,
    });
    r.stub.send(FromSync::TransferProgress {
        id: "t2".into(),
        done: 40,
        total: 100,
        dir: wind_sync_ipc::Direction::Out,
    });
    flush(&mut r);
    let st = r.host.rpc("sync.status", &Value::Null).unwrap();
    let list = st["transfers"].as_array().unwrap();
    assert_eq!(list.len(), 2);
    assert_eq!(list[0]["id"], "t2");
    assert_eq!(list[0]["done"], 40);
    assert_eq!(list[0]["dir"], "out");
    assert_eq!(list[1]["id"], "t1");
    assert_eq!(list[1]["state"], "pending");
    // 每次变化都经 sync.statusChanged 广播，带全量列表
    let last = lock(&r.events).last().cloned().unwrap();
    assert_eq!(last["transfers"].as_array().unwrap().len(), 2);

    // 同步进程退出：没结束的记为失败
    drop(r.stub);
    wait_for(|| {
        let st = r.host.rpc("sync.status", &Value::Null).unwrap();
        st["transfers"]
            .as_array()
            .unwrap()
            .iter()
            .all(|i| i["state"] == "failed")
    });
}

/// 收妥 / 失败的提示照旧（第一步行为不变）。
#[cfg(feature = "any-file")]
#[test]
fn step_one_transfer_toasts_unchanged_with_feature() {
    let (mut r, _got) = rig_with_clip_hook(clip_only());
    r.stub.send(transfer_done("t1", false));
    flush(&mut r);
    let texts: Vec<String> = notices(&r).iter().map(notice_text).collect();
    assert_eq!(texts, ["已收到 图片.jpg，保存在 清风接收"]);
}

/// 拉起限频：5 秒内第二份只提示不拉起；同一对端一分钟至多拉起 3 次。
#[cfg(feature = "any-file")]
#[test]
fn pending_launches_are_rate_limited() {
    let (mut r, launched) = rig_with_launch();
    let base = Instant::now();
    let offset = Arc::new(Mutex::new(Duration::ZERO));
    {
        let offset = offset.clone();
        r.host.set_clock(Box::new(move || base + *lock(&offset)));
    }
    let at = |s: u64, r: &mut Rig, id: &str| {
        *lock(&offset) = Duration::from_secs(s);
        r.stub.send(transfer_pending(id, false));
        flush(r);
    };
    at(0, &mut r, "p-1");
    at(1, &mut r, "p-2");
    at(6, &mut r, "p-3");
    at(12, &mut r, "p-4");
    at(18, &mut r, "p-5");
    at(61, &mut r, "p-6");
    assert_eq!(*lock(&launched), ["p-1", "p-3", "p-4", "p-6"]);
    // 每份都提示
    assert_eq!(notices(&r).len(), 6);
}

/// 拉起限频按对端稳定标识计：改了显示名的同一台照样计入，同名的不同设备各算各的。
#[cfg(feature = "any-file")]
#[test]
fn launch_limit_keys_on_stable_peer_id() {
    let (mut r, launched) = rig_with_launch();
    let base = Instant::now();
    let offset = Arc::new(Mutex::new(Duration::ZERO));
    {
        let offset = offset.clone();
        r.host.set_clock(Box::new(move || base + *lock(&offset)));
    }
    let at = |s: u64, r: &mut Rig, id: &str, name: &str, key: &str| {
        *lock(&offset) = Duration::from_secs(s);
        r.stub.send(transfer_pending_from(id, false, name, key));
        flush(r);
    };
    // 同一台设备每次换个显示名：一分钟内第四次不拉起
    at(0, &mut r, "a-1", "手机一", "dev-a");
    at(6, &mut r, "a-2", "手机二", "dev-a");
    at(12, &mut r, "a-3", "手机三", "dev-a");
    at(18, &mut r, "a-4", "手机四", "dev-a");
    // 同名的另一台设备不受牵连
    at(24, &mut r, "b-1", "手机四", "dev-b");
    assert_eq!(*lock(&launched), ["a-1", "a-2", "a-3", "b-1"]);
}

/// 旧同步进程迟到的互传事件：不进列表、不提示、不拉起。
#[cfg(feature = "any-file")]
#[test]
fn stale_transfer_events_are_dropped() {
    let (mut r, launched) = rig_with_launch();
    lock(&r.host.inner).epoch += 1;
    lock(&r.host.inner).link.as_mut().unwrap().epoch += 1;
    r.stub.send(transfer_pending("old-1", false));
    r.stub.send(FromSync::TransferState {
        id: "old-2".into(),
        state: wind_sync_ipc::TransferState::Done,
        reason: None,
        name: "a".into(),
        size: 1,
        peer: "手机".into(),
        dir: wind_sync_ipc::Direction::In,
    });
    // 哨兵：同一条链路上的消息按序处理，它执行了，前面两条也已处理完
    let before = lock(&r.executed).len();
    r.stub.send(FromSync::Request {
        id: 98,
        method: "dict.reload".into(),
        params: json!({}),
    });
    wait_for(|| lock(&r.executed).len() > before);
    assert!(notices(&r).is_empty());
    assert!(lock(&launched).is_empty());
    let st = r.host.rpc("sync.status", &Value::Null).unwrap();
    assert_eq!(st["transfers"], json!([]));
}

#[cfg(feature = "any-file")]
fn transfer_state(id: &str, state: wind_sync_ipc::TransferState) -> FromSync {
    FromSync::TransferState {
        id: id.into(),
        state,
        reason: None,
        name: format!("{id}.bin"),
        size: 100,
        peer: "电脑".into(),
        dir: wind_sync_ipc::Direction::In,
    }
}

#[cfg(feature = "any-file")]
fn transfer_ids(h: &SyncHost) -> Vec<(String, String)> {
    let st = h.rpc("sync.status", &Value::Null).unwrap();
    st["transfers"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| {
            (
                i["id"].as_str().unwrap().to_string(),
                i["state"].as_str().unwrap().to_string(),
            )
        })
        .collect()
}

/// 清除记录成功后，列表里已结束的项一并去掉并广播；进行中、待确认的保留。
#[cfg(feature = "any-file")]
#[test]
fn transfer_clear_drops_ended_items_from_status() {
    use wind_sync_ipc::TransferState as S;
    let (mut r, _launched) = rig_with_launch();
    r.stub.send(transfer_pending("wait", false));
    r.stub.send(transfer_state("run", S::Active));
    r.stub.send(transfer_state("ok", S::Done));
    r.stub.send(transfer_state("bad", S::Failed));
    flush(&mut r);
    assert_eq!(transfer_ids(&r.host).len(), 4);
    let events = lock(&r.events).len();
    let h = r.host.clone();
    let call = std::thread::spawn(move || {
        h.rpc(
            "sync.command",
            &json!({ "op": "transfer_clear", "args": {} }),
        )
    });
    loop {
        if let ToSync::Command { id, op, .. } = r.stub.next() {
            assert_eq!(op, Op::TransferClear);
            r.stub.send(FromSync::command_reply(id, Ok(json!(2))));
            break;
        }
    }
    assert_eq!(call.join().unwrap().unwrap(), json!(2));
    let want = [
        ("run".to_string(), "active".to_string()),
        ("wait".to_string(), "pending".to_string()),
    ];
    assert_eq!(transfer_ids(&r.host), want);
    let last = lock(&r.events)[events..].last().cloned().expect("应广播");
    assert_eq!(last["transfers"].as_array().unwrap().len(), 2);
}

/// 同步进程退出前结局已写进记录文件、事件没送到：按记录收尾；没有结局的才记「同步进程已退出」。
#[cfg(feature = "any-file")]
#[test]
fn closed_link_keeps_recorded_outcomes() {
    use wind_sync_ipc::TransferState as S;
    let (mut r, _launched) = rig_with_launch();
    r.stub.send(transfer_state("sent", S::Active));
    r.stub.send(transfer_state("live", S::Active));
    flush(&mut r);
    let log = r
        .dir
        .path()
        .join("state/sync")
        .join(wind_sync_ipc::TRANSFER_LOG_FILE);
    std::fs::create_dir_all(log.parent().unwrap()).unwrap();
    std::fs::write(
        &log,
        concat!(
            r#"{"id":"sent","dir":"out","peer":"p","name":"n","size":100,"ts":1,"state":"done","path":""}"#,
            "\n",
            r#"{"id":"live","dir":"in","peer":"p","name":"n","size":100,"ts":1,"state":"active","path":""}"#,
            "\n"
        ),
    )
    .unwrap();
    drop(r.stub);
    wait_for(|| transfer_ids(&r.host).iter().all(|(_, s)| s != "active"));
    let st = r.host.rpc("sync.status", &Value::Null).unwrap();
    let list = st["transfers"].as_array().unwrap();
    let get = |id: &str| list.iter().find(|i| i["id"] == id).unwrap().clone();
    assert_eq!(get("sent")["state"], "done");
    assert_eq!(get("live")["state"], "failed");
    assert_eq!(get("live")["reason"], "同步进程已退出");
}

/// 重置前断开同步：没配过的不拉起进程；配过的（哪怕已关闭）发清除；同步进程拒绝时报错、设置照旧。
#[test]
fn detach_for_reset_clears_only_configured_sync() {
    let dir = tempfile::tempdir().unwrap();
    let host = host_in(dir.path(), true, COMMAND_TIMEOUT);
    assert_eq!(host.detach_for_reset(), Ok(false));
    assert!(!lock(&host.inner).sup.wanted());

    lock(&host.inner).settings = webdav(false);
    let h = host.clone();
    let call = std::thread::spawn(move || h.detach_for_reset());
    let (mut stub, id) = expect_link_command(&host, Op::ClearConfig);
    stub.send(FromSync::command_reply(id, Ok(json!({ "ok": true }))));
    assert_eq!(call.join().unwrap(), Ok(true));
    assert_eq!(lock(&host.inner).settings, SyncSettings::default());

    let mut r = rig();
    assert!(matches!(r.stub.next(), ToSync::Hello { .. }));
    let h = r.host.clone();
    let call = std::thread::spawn(move || h.detach_for_reset());
    let ToSync::Command { id, .. } = r.stub.next() else {
        panic!("应收到命令");
    };
    r.stub
        .send(FromSync::command_reply(id, Err("正在同步".into())));
    assert!(call.join().unwrap().is_err());
    assert_eq!(lock(&r.host.inner).settings, webdav(true));
}

/// 备份带同步配置：配置文本按口令取，其余设置不留存储地址；还原时先导入再补回其余设置。
#[test]
fn backup_carries_sync_config_and_restores_it() {
    let dir = tempfile::tempdir().unwrap();
    let host = host_in(dir.path(), true, COMMAND_TIMEOUT);
    assert!(host.export_for_backup(None).is_err(), "没配过同步");

    let mine = SyncSettings {
        interval_min: 77,
        device_name: "书房".into(),
        ..webdav(false)
    };
    host.rpc("sync.setSettings", &json!({ "settings": mine }))
        .unwrap();
    let h = host.clone();
    let call = std::thread::spawn(move || h.export_for_backup(Some("12345678")));
    wait_for(|| lock(&host.inner).sup.wanted());
    let mut stub = attach_stub(&host);
    assert!(matches!(stub.next(), ToSync::Hello { .. }));
    let ToSync::Command { id, op, args } = stub.next() else {
        panic!("应收到命令");
    };
    assert_eq!(
        (op, &args["passphrase"]),
        (Op::ExportLink, &json!("12345678"))
    );
    stub.send(FromSync::command_reply(
        id,
        Ok(json!({ "link": "windinput-sync#e1.x", "encrypted": true })),
    ));
    let saved = call.join().unwrap().unwrap();
    assert_eq!(saved["encrypted"], true);
    assert!(!saved.to_string().contains("dav.example.com"), "{saved}");

    // 换一台没配过的
    let dir = tempfile::tempdir().unwrap();
    let host = host_in(dir.path(), true, COMMAND_TIMEOUT);
    let (h, c) = (host.clone(), saved.clone());
    let call = std::thread::spawn(move || h.import_from_backup(&c, Some("bad")));
    let (mut stub, id) = expect_link_command(&host, Op::ImportLink);
    stub.send(FromSync::command_reply(id, Err("口令不对".into())));
    assert_eq!(call.join().unwrap().unwrap_err(), "口令不对");
    assert_eq!(lock(&host.inner).settings, SyncSettings::default());
    assert!(matches!(stub.next(), ToSync::Shutdown));

    let dir = tempfile::tempdir().unwrap();
    let host = host_in(dir.path(), true, COMMAND_TIMEOUT);
    let h = host.clone();
    let call = std::thread::spawn(move || h.import_from_backup(&saved, Some("12345678")));
    let (mut stub, id) = expect_link_command(&host, Op::ImportLink);
    save_settings(&settings_path(&dir), &webdav(true)).unwrap();
    stub.send(FromSync::command_reply(id, Ok(json!({ "ok": true }))));
    assert_eq!(call.join().unwrap().unwrap(), None);
    assert_eq!(lock(&host.inner).settings, mine);
}

/// 只开过剪贴板、没有存储：不碰同步进程，还原时不动本机已有的存储。
#[test]
fn backup_without_storage_keeps_local_storage() {
    let dir = tempfile::tempdir().unwrap();
    let host = host_in(dir.path(), true, COMMAND_TIMEOUT);
    let mut clip = SyncSettings::default();
    clip.clip.enabled = true;
    host.rpc("sync.setSettings", &json!({ "settings": clip }))
        .unwrap();
    let saved = host.export_for_backup(None).unwrap();
    assert!(saved.get("link").is_none());

    let dir = tempfile::tempdir().unwrap();
    let host = host_in(dir.path(), true, COMMAND_TIMEOUT);
    host.rpc("sync.setSettings", &json!({ "settings": webdav(true) }))
        .unwrap();
    assert_eq!(host.import_from_backup(&saved, None).unwrap(), None);
    let now = lock(&host.inner).settings.clone();
    assert!(now.enabled && now.clip.enabled);
    assert_eq!(now.backend, webdav(true).backend);
}
