use super::*;
use serde_json::json;

fn roundtrip<T: Serialize + for<'de> Deserialize<'de> + PartialEq + std::fmt::Debug>(m: T) {
    let mut buf = Vec::new();
    write_frame(&mut buf, &m).unwrap();
    let back: T = read_frame(&mut buf.as_slice()).unwrap().unwrap();
    assert_eq!(back, m);
}

fn s3() -> SyncSettings {
    SyncSettings {
        enabled: true,
        backend: Some(Backend::S3 {
            endpoint: "https://s3.example.com".into(),
            region: "auto".into(),
            bucket: "b".into(),
            prefix: "p/".into(),
            access_key_id: "AK".into(),
            path_style: true,
        }),
        ..Default::default()
    }
}

#[test]
fn messages_roundtrip() {
    roundtrip(ToSync::Hello {
        suffix: "_dev".into(),
        userdata_dir: "/u".into(),
        state_dir: "/s".into(),
        settings: s3(),
        portable: true,
    });
    roundtrip(ToSync::Settings(SyncSettings::default()));
    roundtrip(ToSync::Command {
        id: 7,
        op: Op::SetSecret,
        args: json!({"password": "x"}),
    });
    roundtrip(ToSync::reply(3, Ok(json!({"ok": true}))));
    roundtrip(ToSync::reply(3, Err("拒绝".into())));
    roundtrip(ToSync::Shutdown);
    roundtrip(FromSync::Status(Status {
        phase: "idle".into(),
        last_ok: Some(1),
        ..Default::default()
    }));
    roundtrip(FromSync::Request {
        id: 1,
        method: "dict.reload".into(),
        params: json!({}),
    });
    roundtrip(FromSync::command_reply(2, Ok(json!({}))));
}

#[test]
fn status_without_conflict_paths_still_decodes() {
    let st: Status = serde_json::from_str(r#"{"phase":"idle","conflicts":2}"#).unwrap();
    assert_eq!(st.conflicts, 2);
    assert!(st.conflict_paths.is_empty());
}

#[test]
fn wire_names_are_stable() {
    let v = serde_json::to_value(ToSync::Command {
        id: 1,
        op: Op::SyncNow,
        args: Value::Null,
    })
    .unwrap();
    assert_eq!(v["type"], "command");
    assert_eq!(v["op"], "sync_now");
    let v = serde_json::to_value(ToSync::Settings(s3())).unwrap();
    assert_eq!(v["type"], "settings");
    assert_eq!(v["backend"]["type"], "s3");
    assert_eq!(Op::parse("export_key"), Some(Op::ExportKey));
    assert_eq!(Op::parse("create_key"), Some(Op::CreateKey));
    assert_eq!(Op::parse("nope"), None);
}

#[test]
fn empty_settings_use_defaults() {
    let d: SyncSettings = serde_json::from_value(json!({})).unwrap();
    assert_eq!(d, SyncSettings::default());
    assert_eq!(d.interval_min, 15);
}

#[test]
fn old_settings_with_scope_key_still_load() {
    let j: SyncSettings = serde_json::from_value(json!({
        "enabled": true,
        "scope": {"config": false, "schemas": true, "themes": true, "dicts": true}
    }))
    .unwrap();
    assert!(j.enabled);
    let t: SyncSettings = toml::from_str("enabled = true\n[scope]\nconfig = false\n").unwrap();
    assert!(t.enabled);
}

#[test]
fn skip_cert_verify_defaults_off_and_is_written_only_when_on() {
    let s = SyncSettings::default();
    assert!(!s.skip_cert_verify);
    assert!(!toml::to_string(&s).unwrap().contains("skip_cert_verify"));
    let on = SyncSettings {
        skip_cert_verify: true,
        ..Default::default()
    };
    let text = toml::to_string(&on).unwrap();
    assert!(text.contains("skip_cert_verify = true"), "{text}");
    let back: SyncSettings = toml::from_str(&text).unwrap();
    assert!(back.skip_cert_verify);
}

#[test]
fn validate_rejects_bad_settings() {
    assert!(SyncSettings::default().validate().is_ok());
    let mut s = SyncSettings {
        enabled: true,
        ..Default::default()
    };
    assert!(s.validate().is_err(), "启用须有后端");
    s.backend = Some(Backend::Webdav {
        url: "ftp://x".into(),
        user: "u".into(),
    });
    assert!(s.validate().is_err());
    s.backend = Some(Backend::Webdav {
        url: "https://x/dav".into(),
        user: "u".into(),
    });
    assert!(s.validate().is_ok());
    s.interval_min = 0;
    assert!(s.validate().is_err());
}

fn webdav(url: &str) -> SyncSettings {
    SyncSettings {
        backend: Some(Backend::Webdav {
            url: url.into(),
            user: "u".into(),
        }),
        ..Default::default()
    }
}

#[test]
fn validate_rejects_userinfo_in_urls() {
    for u in [
        "https://user:pass@dav.example.com/x",
        "https://user@dav.example.com/x",
        "http://a:b@127.0.0.1/x",
    ] {
        let e = webdav(u).validate().unwrap_err();
        assert!(e.contains("用户名或密码"), "{u}: {e}");
    }
    let mut s = webdav("https://dav.example.com/a@b");
    assert!(s.validate().is_ok(), "路径里的 @ 不是 userinfo");
    s.backend = Some(Backend::S3 {
        endpoint: "https://k:s@s3.example.com".into(),
        region: String::new(),
        bucket: "b".into(),
        prefix: String::new(),
        access_key_id: "AK".into(),
        path_style: false,
    });
    assert!(s.validate().is_err());
}

#[test]
fn validate_allows_plain_http_only_for_local_hosts() {
    for u in [
        "http://localhost:8080/dav",
        "http://127.0.0.1/x",
        "http://10.1.2.3/x",
        "http://172.16.0.9/x",
        "http://192.168.1.5:5005/x",
        "http://[::1]:80/x",
        "http://169.254.1.1/x",
    ] {
        assert!(webdav(u).validate().is_ok(), "{u}");
    }
    for u in [
        "http://dav.example.com/x",
        "http://8.8.8.8/x",
        "http://172.32.0.1/x",
        "http://192.169.0.1/x",
        "http://localhost.evil.com/x",
    ] {
        let e = webdav(u).validate().unwrap_err();
        assert!(e.contains("https"), "{u}: {e}");
    }
    assert!(webdav("https://dav.example.com/x").validate().is_ok());
}

#[test]
fn confirm_mass_delete_op_wire_name() {
    assert_eq!(
        Op::parse("confirm_mass_delete"),
        Some(Op::ConfirmMassDelete)
    );
}

#[test]
fn oversized_and_truncated_frames_error() {
    let mut huge = ((MAX_FRAME + 1) as u32).to_be_bytes().to_vec();
    huge.extend_from_slice(b"{}");
    assert!(read_frame::<_, ToSync>(&mut huge.as_slice()).is_err());
    let mut buf = Vec::new();
    write_frame(&mut buf, &ToSync::Shutdown).unwrap();
    buf.truncate(buf.len() - 1);
    assert!(read_frame::<_, ToSync>(&mut buf.as_slice()).is_err());
    assert!(
        read_frame::<_, ToSync>(&mut [].as_slice())
            .unwrap()
            .is_none()
    );
}

#[test]
fn device_ops_wire_names() {
    assert_eq!(Op::parse("list_devices"), Some(Op::ListDevices));
    assert_eq!(Op::parse("remove_device"), Some(Op::RemoveDevice));
}

#[test]
fn device_name_defaults_empty_and_is_length_limited() {
    let d: SyncSettings = serde_json::from_value(json!({})).unwrap();
    assert_eq!(d.device_name, "");
    let mut s = SyncSettings {
        device_name: "办".repeat(MAX_DEVICE_NAME_CHARS),
        ..Default::default()
    };
    assert!(s.validate().is_ok(), "按字符计数，64 个汉字可以");
    s.device_name.push('x');
    assert!(s.validate().is_err());
}

#[test]
fn group_ops_wire_names() {
    for (name, op) in [
        ("rename_device", Op::RenameDevice),
        ("set_group_name", Op::SetGroupName),
        ("join_group", Op::JoinGroup),
        ("leave_group", Op::LeaveGroup),
        ("claim_device", Op::ClaimDevice),
        ("confirm_identity", Op::ConfirmIdentity),
        ("purge_device", Op::PurgeDevice),
        ("export_link", Op::ExportLink),
        ("import_link", Op::ImportLink),
        ("inspect_link", Op::InspectLink),
        ("clear_config", Op::ClearConfig),
    ] {
        assert_eq!(Op::parse(name), Some(op), "{name}");
        assert_eq!(serde_json::to_value(op).unwrap(), json!(name));
    }
}

/// 清除配置会改写设置与机密，导入配置文本进行中不得放行。
#[test]
fn clear_config_is_not_allowed_while_importing() {
    assert!(!allowed_while_importing(Op::ClearConfig));
}

#[test]
fn hello_without_portable_decodes_as_false() {
    let m: ToSync = serde_json::from_value(json!({
        "type": "hello", "suffix": "", "userdata_dir": "/u", "state_dir": "/s", "settings": {},
    }))
    .unwrap();
    assert!(
        matches!(
            m,
            ToSync::Hello {
                portable: false,
                ..
            }
        ),
        "{m:?}"
    );
}

#[test]
fn status_carries_identity_fields() {
    let st = Status {
        device: "pc".into(),
        device_name: "家里电脑".into(),
        group: "home".into(),
        group_name: "家".into(),
        needs_identity: true,
        ..Default::default()
    };
    let host = StatusHost {
        installed: true,
        enabled: true,
        running: true,
        phase: "idle",
        last_error: None,
    };
    assert_eq!(status_view(&st, &host)["device_name"], "家里电脑");
    let v = serde_json::to_value(st).unwrap();
    assert_eq!(v["device_name"], "家里电脑");
    assert_eq!(
        (
            &v["device"],
            &v["group"],
            &v["group_name"],
            &v["needs_identity"]
        ),
        (&json!("pc"), &json!("home"), &json!("家"), &json!(true))
    );
}

#[test]
fn status_without_round_fields_still_decodes() {
    let st: Status = serde_json::from_str(r#"{"phase":"idle"}"#).unwrap();
    assert_eq!(st.round, 0);
    assert_eq!(st.last_round, None);
    roundtrip(Status {
        round: 3,
        last_round: Some(RoundStats {
            ok: false,
            downloaded: 1,
            uploaded: 2,
            conflicts: 3,
            error: Some("x".into()),
            forced: true,
        }),
        ..Default::default()
    });
}

#[test]
fn content_defaults_all_on() {
    let s: SyncSettings = serde_json::from_str(r#"{"enabled":true}"#).unwrap();
    assert_eq!(s.content, SyncContent::default());
    assert!(s.content.learned && s.content.completion && s.content.stats);
    let s: SyncSettings = serde_json::from_str(r#"{"content":{"stats":false}}"#).unwrap();
    assert!(s.content.learned && s.content.completion && !s.content.stats);
}

#[test]
fn content_all_on_is_omitted_when_serialized() {
    let v = serde_json::to_value(SyncSettings::default()).unwrap();
    assert!(v.get("content").is_none());
    let s = SyncSettings {
        content: SyncContent {
            learned: false,
            ..Default::default()
        },
        ..Default::default()
    };
    let v = serde_json::to_value(&s).unwrap();
    assert_eq!(v["content"]["learned"], false);
    assert_eq!(serde_json::from_value::<SyncSettings>(v).unwrap(), s);
}

#[test]
fn status_omits_empty_removed_with_data() {
    let v = serde_json::to_value(Status::default()).unwrap();
    assert!(v.get("removed_with_data").is_none(), "{v}");
    let s = Status {
        removed_with_data: vec!["pc".into()],
        ..Default::default()
    };
    let v = serde_json::to_value(&s).unwrap();
    assert_eq!(v["removed_with_data"], json!(["pc"]));
    assert_eq!(serde_json::from_value::<Status>(v).unwrap(), s);
}

#[test]
fn status_carries_usage() {
    let v = serde_json::to_value(Status::default()).unwrap();
    for k in ["usage", "usage_busy", "usage_error"] {
        assert!(v.get(k).is_none(), "空时省略 {k}: {v}");
    }
    let s = Status {
        usage: Some(Usage {
            computed_at: 1_795_000_000,
            total: 3000,
            blobs: 2000,
            blobs_unreferenced: Some(100),
            devices: vec![DeviceUsage {
                id: "pc".into(),
                learned: 700,
                stats: 200,
            }],
            other: 100,
            resources: Some(ResourceUsage {
                themes: 1500,
                extensions: 0,
                schemas: 10,
            }),
            provider: Some(ProviderUsage {
                used: 5000,
                available: Some(10),
                quota: None,
            }),
        }),
        usage_busy: true,
        usage_error: Some("断网".into()),
        ..Default::default()
    };
    roundtrip(FromSync::Status(s.clone()));
    let v = serde_json::to_value(&s).unwrap();
    assert_eq!(v["usage"]["devices"][0]["stats"], 200);
    assert_eq!(v["usage"]["provider"]["used"], 5000);
    assert_eq!(v["usage_busy"], true);
    let unknown = Usage::default();
    let v = serde_json::to_value(&unknown).unwrap();
    assert!(v.get("blobs_unreferenced").is_none(), "无法确定时省略: {v}");
    assert_eq!(Op::parse("refresh_usage"), Some(Op::RefreshUsage));
}

/// 设置页状态视图：宿主字段由参数给出，`last_error` 用宿主判定的值；四个可选字段空时省略。
#[test]
fn status_view_fields_and_omission() {
    let host = StatusHost {
        installed: true,
        enabled: true,
        running: false,
        phase: "idle",
        last_error: Some("宿主的错误"),
    };
    let st = Status {
        phase: "syncing".into(),
        last_error: Some("进程的错误".into()),
        device: "pc".into(),
        round: 3,
        ..Default::default()
    };
    let v = status_view(&st, &host);
    assert_eq!(v["phase"], "idle");
    assert_eq!(v["last_error"], "宿主的错误");
    assert_eq!(v["running"], false);
    assert_eq!(v["device"], "pc");
    assert!(v.get("round").is_none(), "{v}");
    for k in ["removed_with_data", "usage", "usage_busy", "usage_error"] {
        assert!(v.get(k).is_none(), "空时省略 {k}: {v}");
    }
    let st = Status {
        removed_with_data: vec!["old".into()],
        usage: Some(Usage {
            total: 9,
            ..Default::default()
        }),
        usage_busy: true,
        usage_error: Some("断网".into()),
        ..Default::default()
    };
    let v = status_view(&st, &host);
    assert_eq!(v["removed_with_data"], json!(["old"]));
    assert_eq!(v["usage"]["total"], 9);
    assert_eq!(v["usage_busy"], true);
    assert_eq!(v["usage_error"], "断网");
}

/// 互通圈状态与圈号原样进视图（界面据此决定配对按钮与圈号行）。
#[test]
fn status_view_carries_key_state_and_circle() {
    let host = StatusHost {
        installed: true,
        enabled: true,
        running: true,
        phase: "idle",
        last_error: None,
    };
    let st = Status {
        has_key: true,
        key_state: "circle".into(),
        circle: "ab12cd".into(),
        ..Default::default()
    };
    let v = status_view(&st, &host);
    assert_eq!(v["key_state"], "circle");
    assert_eq!(v["circle"], "ab12cd");
    let back: Status = serde_json::from_value(serde_json::to_value(&st).unwrap()).unwrap();
    assert_eq!(back, st);
}

/// 存储地址末尾的斜杠在写盘前去掉，多少个都一样；其余字段不动。
#[test]
fn normalize_strips_trailing_slashes_from_storage_urls() {
    let mut s = webdav(" https://dav.example.com/dav// ");
    s.normalize();
    assert_eq!(s, webdav("https://dav.example.com/dav"));
    let with_endpoint = |e: &str| {
        let mut s = s3();
        if let Some(Backend::S3 { endpoint, .. }) = &mut s.backend {
            *endpoint = e.into();
        }
        s
    };
    let mut s = with_endpoint("https://h:9000/");
    s.normalize();
    assert_eq!(s, with_endpoint("https://h:9000"));
}

#[test]
fn unknown_backend_type_loads_as_unknown() {
    let text = "enabled = true\ndevice_name = \"书房\"\n[backend]\ntype = \"future_cloud\"\naccount = \"a@b\"\n";
    let s: SyncSettings = toml::from_str(text).unwrap();
    assert_eq!(s.backend, Some(Backend::Unknown));
    assert!(s.enabled);
    assert_eq!(s.device_name, "书房");
    assert!(s.backend_unknown());
    let j: SyncSettings =
        serde_json::from_value(json!({"backend": {"type": "future_cloud", "x": 1}})).unwrap();
    assert_eq!(j.backend, Some(Backend::Unknown));
}

#[test]
fn unknown_backend_fails_validate_and_is_not_written() {
    let mut s = SyncSettings {
        backend: Some(Backend::Unknown),
        ..SyncSettings::default()
    };
    s.normalize();
    assert_eq!(s.validate(), Err(BACKEND_UNKNOWN.to_string()));
    let dir = std::env::temp_dir().join(format!("wind-sync-ipc-unknown-{}", std::process::id()));
    let path = dir.join(SETTINGS_FILE);
    let _ = std::fs::create_dir_all(&dir);
    std::fs::write(&path, "[backend]\ntype = \"future_cloud\"\n").unwrap();
    assert_eq!(
        save_settings_file(&path, &s),
        Err(BACKEND_UNKNOWN.to_string())
    );
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        "[backend]\ntype = \"future_cloud\"\n"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn unknown_backend_survives_the_pipe() {
    // 宿主经管道把设置下发给同步进程：未知类型仍要认作未知，不能解析失败
    roundtrip(ToSync::Settings(SyncSettings {
        backend: Some(Backend::Unknown),
        ..SyncSettings::default()
    }));
}

#[test]
fn unknown_backend_can_only_be_replaced_by_a_known_one() {
    let old = SyncSettings {
        enabled: true,
        backend: Some(Backend::Unknown),
        ..SyncSettings::default()
    };
    let only_interval = SyncSettings {
        interval_min: 30,
        ..SyncSettings::default()
    };
    assert_eq!(
        only_interval.check_replaces(&old),
        Err(BACKEND_UNKNOWN.to_string())
    );
    assert_eq!(
        webdav("https://dav.example.com").check_replaces(&old),
        Ok(())
    );
    assert_eq!(
        only_interval.check_replaces(&SyncSettings::default()),
        Ok(())
    );
}

fn official(account_id: &str) -> SyncSettings {
    SyncSettings {
        enabled: true,
        backend: Some(Backend::Official {
            account_id: account_id.into(),
            account: "a***@x.com".into(),
        }),
        ..Default::default()
    }
}

/// 官方同步存储：线上形态与往返；没登录（账号号为空）过不了校验；其余未知类型仍认作未知。
#[test]
fn official_backend_serde_and_validate() {
    let v = json!({"type": "official", "account_id": "u1", "account": "a***@x.com"});
    let b: Backend = serde_json::from_value(v.clone()).unwrap();
    assert_eq!(b, official("u1").backend.unwrap());
    assert_eq!(serde_json::to_value(&b).unwrap(), v);
    roundtrip(ToSync::Settings(official("u1")));
    let text = toml::to_string_pretty(&official("u1")).unwrap();
    assert_eq!(
        toml::from_str::<SyncSettings>(&text).unwrap(),
        official("u1")
    );
    assert_eq!(official("u1").validate(), Ok(()));
    assert_eq!(official(" ").validate(), Err(NEED_LOGIN.to_string()));
    assert_eq!(NEED_LOGIN, "请先登录清风账号");
    // 缺账号号不让整份设置解析失败
    let s: SyncSettings = serde_json::from_value(json!({"backend": {"type": "official"}})).unwrap();
    assert_eq!(s.validate(), Err(NEED_LOGIN.to_string()));
    let s: SyncSettings =
        serde_json::from_value(json!({"backend": {"type": "future_cloud"}})).unwrap();
    assert_eq!(s.backend, Some(Backend::Unknown));
}

/// 状态视图原样带出官方同步状态与登录进度，空时省略。
#[test]
fn status_view_carries_official_and_login() {
    let host = StatusHost {
        installed: true,
        enabled: true,
        running: true,
        phase: "idle",
        last_error: None,
    };
    let v = status_view(&Status::default(), &host);
    assert!(
        v.get("official").is_none() && v.get("login").is_none(),
        "{v}"
    );
    let official = OfficialStatus {
        account: "a***@x.com".into(),
        used: 5,
        quota: 10,
        state: "read_only".into(),
        expires_at: Some(100),
        purge_at: None,
        manage_url: "https://example.com/account".into(),
        checked_at: 42,
    };
    let login = LoginStatus {
        id: 3,
        state: "waiting".into(),
        method: "device".into(),
        user_code: "ABCD-EFGH".into(),
        verification_uri: "https://example.com/device".into(),
        expires_at: 300,
        ..Default::default()
    };
    let st = Status {
        official: Some(official.clone()),
        login: Some(login.clone()),
        ..Default::default()
    };
    let v = status_view(&st, &host);
    assert_eq!(v["official"], serde_json::to_value(&official).unwrap());
    assert_eq!(v["login"], serde_json::to_value(&login).unwrap());
    assert_eq!(v["official"]["state"], "read_only");
    assert_eq!(v["login"]["user_code"], "ABCD-EFGH");
    assert_eq!(v["login"]["id"], 3);
    roundtrip(FromSync::Status(st));
}

#[test]
fn op_parse_login() {
    assert_eq!(Op::parse("login_start"), Some(Op::LoginStart));
    assert_eq!(Op::parse("login_callback"), Some(Op::LoginCallback));
    assert_eq!(Op::parse("login_cancel"), Some(Op::LoginCancel));
    for op in [Op::LoginStart, Op::LoginCallback, Op::LoginCancel] {
        assert!(!allowed_while_importing(op));
    }
}

#[test]
fn resource_switches_default_on_and_map_to_skip_prefixes() {
    assert!(SyncContent::default().skip_prefixes().is_empty());
    let s: SyncSettings = serde_json::from_str(r#"{"content":{"themes":false}}"#).unwrap();
    assert!(s.content.extensions && s.content.schemas && s.content.learned);
    assert_eq!(s.content.skip_prefixes(), ["themes", "mobile/skins"]);
    let all = SyncContent {
        themes: false,
        extensions: false,
        schemas: false,
        ..Default::default()
    };
    assert_eq!(
        all.skip_prefixes(),
        ["themes", "mobile/skins", "extensions", "schemas"]
    );
}

#[test]
fn resource_switches_do_not_gate_the_learn_round() {
    let c = SyncContent {
        learned: false,
        completion: false,
        stats: false,
        ..Default::default()
    };
    assert!(!c.any_learn());
}

#[test]
fn mode_defaults_to_periodic_and_is_written_only_when_changed() {
    let s = SyncSettings::default();
    assert_eq!(s.mode, SyncMode::Periodic);
    assert!(!toml::to_string(&s).unwrap().contains("mode"));
    // 旧配置文件没有这个键
    let old: SyncSettings = toml::from_str("enabled = false\ninterval_min = 15\n").unwrap();
    assert_eq!(old.mode, SyncMode::Periodic);
    for (m, name) in [
        (SyncMode::Realtime, "realtime"),
        (SyncMode::Manual, "manual"),
    ] {
        let s = SyncSettings {
            mode: m,
            ..SyncSettings::default()
        };
        let text = toml::to_string(&s).unwrap();
        assert!(text.contains(&format!("mode = \"{name}\"")), "{text}");
        assert_eq!(toml::from_str::<SyncSettings>(&text).unwrap().mode, m);
    }
    // 不认识的值（将来加了新档、或手改）按默认处理，不让整份设置解析失败
    let odd: SyncSettings = toml::from_str("mode = \"turbo\"\n").unwrap();
    assert_eq!(odd.mode, SyncMode::Periodic);
}

#[test]
fn mode_decides_what_triggers_a_round() {
    assert!(SyncMode::Realtime.watches_files() && SyncMode::Realtime.schedules());
    assert!(!SyncMode::Periodic.watches_files() && SyncMode::Periodic.schedules());
    assert!(!SyncMode::Manual.watches_files() && !SyncMode::Manual.schedules());
}

#[test]
fn status_view_reports_local_changes_only_when_there_are_some() {
    let host = StatusHost {
        installed: true,
        enabled: true,
        running: true,
        phase: "idle",
        last_error: None,
    };
    let none = status_view(&Status::default(), &host);
    assert!(none.get("local_changes").is_none());
    let some = status_view(
        &Status {
            local_changes: 3,
            ..Status::default()
        },
        &host,
    );
    assert_eq!(some["local_changes"], 3);
}

#[test]
fn resolve_conflict_op_round_trips_by_name() {
    assert_eq!(Op::parse("resolve_conflict"), Some(Op::ResolveConflict));
}

#[test]
fn status_view_carries_update_notice_only_when_set() {
    let host = StatusHost {
        installed: true,
        enabled: true,
        running: true,
        phase: "idle",
        last_error: None,
    };
    let v = status_view(&Status::default(), &host);
    assert!(v.get("update_notice").is_none(), "{v}");
    let st = Status {
        update_notice: Some("请更新".into()),
        ..Default::default()
    };
    assert_eq!(status_view(&st, &host)["update_notice"], "请更新");
    // 同步进程 → core 的 JSON 往返也要带上
    let back: Status = serde_json::from_value(serde_json::to_value(&st).unwrap()).unwrap();
    assert_eq!(back.update_notice.as_deref(), Some("请更新"));
}

#[test]
fn validate_allows_clip_only_without_backend() {
    let s = SyncSettings {
        clip: ClipSettings {
            enabled: true,
            ..Default::default()
        },
        ..Default::default()
    };
    assert!(s.validate().is_ok());
    assert!(!s.files_enabled());
    assert!(s.clip_active());
}

/// 没有存储时「启用」规范化为关：只开剪贴板合法，之后关掉剪贴板也不会卡在校验不过的状态。
#[test]
fn normalize_turns_off_enabled_without_backend() {
    let mut s = SyncSettings {
        enabled: true,
        clip: ClipSettings {
            enabled: true,
            ..Default::default()
        },
        ..Default::default()
    };
    s.normalize();
    assert!(!s.enabled);
    assert!(s.validate().is_ok());
    s.clip.enabled = false;
    s.normalize();
    assert!(s.validate().is_ok(), "关掉剪贴板仍能保存");
    // 有存储时不动
    let mut w = SyncSettings {
        enabled: true,
        backend: Some(Backend::Webdav {
            url: "https://dav.example.com/x".into(),
            user: "u".into(),
        }),
        ..Default::default()
    };
    w.normalize();
    assert!(w.enabled);
}

#[test]
fn validate_rejects_enabled_without_backend_even_with_clip() {
    let s = SyncSettings {
        enabled: true,
        clip: ClipSettings {
            enabled: true,
            ..Default::default()
        },
        ..Default::default()
    };
    assert!(s.validate().is_err());
}

#[test]
fn validate_rejects_files_without_backend() {
    let s = SyncSettings {
        enabled: true,
        ..Default::default()
    };
    assert!(s.validate().is_err());
    assert!(!s.clip_active());
}

#[test]
fn clip_settings_default_off_and_not_written() {
    let s = SyncSettings::default();
    assert_eq!(s.clip, ClipSettings::default());
    assert!(!toml::to_string(&s).unwrap().contains("clip"));
    assert_eq!(Op::parse("create_key_local"), Some(Op::CreateKeyLocal));
    assert_eq!(Op::parse("set_key"), Some(Op::SetKey));
}

/// 两个子开关缺省开、开着不写出；关掉才写出，且读回来仍是关。旧配置（没有这两项）读成开。
#[test]
fn clip_sub_switches_default_on_and_roundtrip() {
    let on = SyncSettings {
        clip: ClipSettings {
            enabled: true,
            ..ClipSettings::default()
        },
        ..SyncSettings::default()
    };
    let text = toml::to_string(&on).unwrap();
    assert!(!text.contains("text") && !text.contains("files"), "{text}");
    let old: SyncSettings = toml::from_str("[clip]\nenabled = true\n").unwrap();
    assert!(old.clip.text && old.clip.files);

    let mut off = on.clone();
    off.clip.text = false;
    off.clip.files = false;
    let text = toml::to_string(&off).unwrap();
    assert!(
        text.contains("text = false") && text.contains("files = false"),
        "{text}"
    );
    let back: SyncSettings = toml::from_str(&text).unwrap();
    assert!(!back.clip.text && !back.clip.files);
}

/// 总开关关着时，子开关再开也不工作；总开关开着才各管各的。
#[test]
fn sub_switches_only_work_under_the_master() {
    let mut c = ClipSettings::default();
    assert!(!c.text_active() && !c.files_active(), "总开关关");
    c.enabled = true;
    assert!(c.text_active() && c.files_active());
    c.text = false;
    assert!(!c.text_active() && c.files_active());
    c.files = false;
    assert!(!c.files_active());
}

#[test]
fn lan_clip_op_wire_names() {
    assert_eq!(Op::parse("pair_open"), Some(Op::PairOpen));
    assert_eq!(Op::parse("pair_close"), Some(Op::PairClose));
    assert_eq!(Op::parse("pair_join"), Some(Op::PairJoin));
    assert_eq!(Op::parse("clip_peers"), Some(Op::ClipPeers));
    assert_eq!(Op::parse("clip_fetch_image"), Some(Op::ClipFetchImage));
}

#[test]
fn clip_notice_wire_form() {
    let m = FromSync::ClipNotice {
        kind: ClipNotice::ImageLanOnly,
    };
    roundtrip(m.clone());
    let wire = serde_json::to_value(&m).unwrap();
    assert_eq!(wire["type"], "clip_notice");
    assert_eq!(wire["kind"], "image_lan_only");
    let t = FromSync::ClipNotice {
        kind: ClipNotice::ImageTooLarge { max_mb: 4 },
    };
    roundtrip(t.clone());
    let t = serde_json::to_value(t).unwrap();
    assert_eq!(t["kind"]["image_too_large"]["max_mb"], 4);
    assert_eq!(image_too_large_text(4), "图片超过 4 MB，未同步");
    let i = serde_json::to_value(FromSync::ClipNotice {
        kind: ClipNotice::IncomingTooLarge { max_mb: 8 },
    })
    .unwrap();
    assert_eq!(i["kind"]["incoming_too_large"]["max_mb"], 8);
    assert!(incoming_too_large_text(8).contains("8 MB"));
}

#[test]
fn clip_notify_and_image_limit_default_not_written() {
    let s = SyncSettings {
        clip: ClipSettings {
            enabled: true,
            ..Default::default()
        },
        ..Default::default()
    };
    let t = toml::to_string(&s).unwrap();
    assert!(!t.contains("notify"), "{t}");
    assert!(!t.contains("image_max_mb"), "{t}");
    let back: SyncSettings = toml::from_str(&t).unwrap();
    assert_eq!(back.clip.notify, ClipNotify::Full);
    assert_eq!(back.clip.image_max_mb, 50);
    assert_eq!(back.clip.image_limit(), 50 * 1024 * 1024);
}

#[test]
fn clip_notify_and_image_limit_round_trip() {
    for (n, wire) in [(ClipNotify::Brief, "brief"), (ClipNotify::Off, "off")] {
        let s = SyncSettings {
            clip: ClipSettings {
                notify: n,
                image_max_mb: 3,
                ..Default::default()
            },
            ..Default::default()
        };
        let t = toml::to_string(&s).unwrap();
        assert!(t.contains(&format!("notify = \"{wire}\"")), "{t}");
        assert!(t.contains("image_max_mb = 3"), "{t}");
        assert_eq!(toml::from_str::<SyncSettings>(&t).unwrap(), s);
        let j = serde_json::to_value(&s).unwrap();
        assert_eq!(j["clip"]["notify"], wire);
        assert_eq!(serde_json::from_value::<SyncSettings>(j).unwrap(), s);
    }
}

/// 越界的单张上限读入时夹到 1..=200，不让整份设置失败；不认识的提示方式按完整提示。
#[test]
fn clip_settings_clamp_and_tolerate_on_read() {
    let read = |body: &str| {
        toml::from_str::<SyncSettings>(&format!("[clip]\n{body}\n"))
            .unwrap()
            .clip
    };
    assert_eq!(read("image_max_mb = 120").image_max_mb, 120);
    assert_eq!(read("image_max_mb = 0").image_max_mb, 1);
    assert_eq!(read("image_max_mb = -3").image_max_mb, 1);
    assert_eq!(read("image_max_mb = 300").image_max_mb, 200);
    assert_eq!(read("image_max_mb = 99999999999").image_max_mb, 200);
    assert_eq!(read("image_max_mb = \"x\"").image_max_mb, 50);
    assert_eq!(read("notify = \"loud\"").notify, ClipNotify::Full);
    let j: SyncSettings = serde_json::from_str(r#"{"clip":{"image_max_mb":2.0}}"#).unwrap();
    assert_eq!(j.clip.image_max_mb, 2);
    // 程序里直接构造的越界值：上限按夹过的算，规范化时改写
    let mut s = SyncSettings {
        clip: ClipSettings {
            image_max_mb: 0,
            ..Default::default()
        },
        ..Default::default()
    };
    assert_eq!(s.clip.image_limit(), 1024 * 1024);
    s.clip.image_max_mb = 500;
    assert_eq!(s.clip.image_limit(), 200 * 1024 * 1024);
    s.normalize();
    assert_eq!(s.clip.image_max_mb, 200);
}

/// 取图总时限随大小放宽：30 秒起、512 KiB/s，封顶 10 分钟。
#[test]
fn fetch_deadline_grows_with_size_and_is_capped() {
    use std::time::Duration;
    assert_eq!(clip_fetch_deadline(0), Duration::from_secs(30));
    assert_eq!(clip_fetch_deadline(10 << 20), Duration::from_secs(50));
    assert_eq!(clip_fetch_deadline(200 << 20), Duration::from_secs(430));
    assert_eq!(clip_fetch_deadline(u64::MAX), CLIP_FETCH_MAX);
    assert_eq!(CLIP_FETCH_MAX, Duration::from_secs(600));
}

#[test]
fn clip_messages_roundtrip_and_debug_hides_content() {
    let m = FromSync::ClipReceived {
        from_name: "书房".into(),
        from_dev: "pc-a".into(),
        id: "pc-a-1-abcd".into(),
        text: "账号密码 secret-xyz".into(),
        written: false,
    };
    roundtrip(m.clone());
    assert!(
        serde_json::to_value(&m).unwrap().get("written").is_none(),
        "没写入时不带"
    );
    let d = format!("{m:?}");
    assert!(!d.contains("secret-xyz"), "{d}");
    assert!(d.contains("pc-a-1-abcd"), "{d}");
    let wire = serde_json::to_value(&m).unwrap();
    assert_eq!(wire["type"], "clip_received");
    assert_eq!(wire["text"], "账号密码 secret-xyz");

    let o = FromSync::ClipImageOffer {
        from_dev: "pc-a".into(),
        from_name: "书房".into(),
        id: "img-1".into(),
        size: 1234,
        thumb_png: vec![0x89, b'P', b'N', b'G'],
    };
    roundtrip(o.clone());
    assert!(!format!("{o:?}").contains("80, 78, 71"));
}

#[test]
fn recv_dir_default_empty_not_written_and_round_trips() {
    let s = SyncSettings {
        clip: ClipSettings {
            enabled: true,
            ..Default::default()
        },
        ..Default::default()
    };
    assert!(s.clip.recv_dir.is_empty());
    let t = toml::to_string(&s).unwrap();
    assert!(!t.contains("recv_dir"), "{t}");
    let s = SyncSettings {
        clip: ClipSettings {
            recv_dir: "D:\\收件".into(),
            ..Default::default()
        },
        ..Default::default()
    };
    let t = toml::to_string(&s).unwrap();
    assert!(t.contains("recv_dir"), "{t}");
    assert_eq!(toml::from_str::<SyncSettings>(&t).unwrap(), s);
    let j = serde_json::to_value(&s).unwrap();
    assert_eq!(j["clip"]["recv_dir"], "D:\\收件");
    assert_eq!(serde_json::from_value::<SyncSettings>(j).unwrap(), s);
}

#[test]
fn transfer_messages_round_trip() {
    for (kind, wire) in [
        (TransferKind::File, "file"),
        (TransferKind::Image, "image"),
        (TransferKind::Text, "text"),
    ] {
        let m = FromSync::TransferDone {
            id: "ph-1-abcd".into(),
            from_name: "手机".into(),
            name: "图片.jpg".into(),
            size: 1234,
            kind,
            path: "/home/u/下载/清风接收/图片.jpg".into(),
            to_clipboard: kind == TransferKind::Text,
        };
        roundtrip(m.clone());
        let j = serde_json::to_value(&m).unwrap();
        assert_eq!(j["type"], "transfer_done");
        assert_eq!(j["kind"], wire);
        let d = format!("{m:?}");
        assert!(d.contains("ph-1-abcd") && d.contains("图片.jpg"), "{d}");
    }
    let f = FromSync::TransferFailed {
        from_name: "手机".into(),
        reason: "无法使用接收目录".into(),
    };
    roundtrip(f.clone());
    assert_eq!(serde_json::to_value(&f).unwrap()["type"], "transfer_failed");
}

#[test]
fn transfer_done_text_names_file_and_folder() {
    assert_eq!(
        transfer_done_text("图片.jpg", "/home/u/下载/清风接收/图片.jpg", false),
        "已收到 图片.jpg，保存在 清风接收"
    );
    assert_eq!(
        transfer_done_text("a.txt", r"C:\Users\u\Downloads\清风接收\a.txt", false),
        "已收到 a.txt，保存在 清风接收"
    );
    // 取不到目录名时用泛称
    assert_eq!(
        transfer_done_text("a.txt", "", false),
        "已收到 a.txt，保存在 接收目录"
    );
    assert_eq!(
        transfer_done_text("a.txt", "a.txt", false),
        "已收到 a.txt，保存在 接收目录"
    );
    // 短文本进剪贴板：不提名字与路径
    assert_eq!(
        transfer_done_text("文本-1.txt", "", true),
        "已收到文本，已放入剪贴板"
    );
}

#[test]
fn transfer_failed_text_shows_reason() {
    assert_eq!(
        transfer_failed_text("无法使用接收目录"),
        "接收失败：无法使用接收目录"
    );
}

#[test]
fn file_mb_defaults_omitted_and_clamped() {
    let t = toml::to_string(&ClipSettings::default()).unwrap();
    assert!(
        !t.contains("auto_accept_mb") && !t.contains("file_max_mb"),
        "{t}"
    );
    let c = ClipSettings {
        auto_accept_mb: 5,
        file_max_mb: 100,
        ..ClipSettings::default()
    };
    let t = toml::to_string(&c).unwrap();
    assert!(
        t.contains("auto_accept_mb = 5") && t.contains("file_max_mb = 100"),
        "{t}"
    );
    let back: ClipSettings = toml::from_str(&t).unwrap();
    assert_eq!(back, c);

    let read = |s: &str| toml::from_str::<ClipSettings>(s).unwrap();
    assert_eq!(read("auto_accept_mb = 0").auto_accept_mb, 1);
    assert_eq!(read("auto_accept_mb = 9999").auto_accept_mb, 2048);
    assert_eq!(read("file_max_mb = -1").file_max_mb, 1);
    assert_eq!(read("file_max_mb = 99999999999").file_max_mb, 2048);
    assert_eq!(read("auto_accept_mb = \"x\"").auto_accept_mb, 20);
    assert_eq!(read("file_max_mb = \"x\"").file_max_mb, 2048);
    assert_eq!(read("").auto_accept_mb, 20);

    let mut s = SyncSettings::default();
    s.clip.auto_accept_mb = 0;
    s.clip.file_max_mb = 5000;
    s.normalize();
    assert_eq!((s.clip.auto_accept_mb, s.clip.file_max_mb), (1, 2048));
}

#[test]
fn transfer_from_sync_roundtrip() {
    roundtrip(FromSync::TransferPending {
        id: "t1".into(),
        from_name: "手机".into(),
        from_key: "dev-phone".into(),
        name: "a.zip".into(),
        size: 5 << 30,
        kind: TransferKind::File,
        expires_at_ms: 1_700_000_000_000,
        risky: true,
    });
    // 缺 risky 的按 false 读
    let v = serde_json::json!({
        "type": "transfer_pending", "id": "t2", "from_name": "a", "name": "b",
        "size": 1, "kind": "file", "expires_at_ms": 2,
    });
    assert!(matches!(
        serde_json::from_value::<FromSync>(v).unwrap(),
        FromSync::TransferPending { risky: false, .. }
    ));
    roundtrip(FromSync::TransferProgress {
        id: "t1".into(),
        done: 10,
        total: 20,
        dir: Direction::Out,
    });
    for state in [
        TransferState::Pending,
        TransferState::Active,
        TransferState::Done,
        TransferState::Rejected,
        TransferState::Cancelled,
        TransferState::Failed,
    ] {
        roundtrip(FromSync::TransferState {
            id: "t1".into(),
            state,
            reason: Some("磁盘空间不足".into()),
            name: "a.zip".into(),
            size: 5 << 30,
            peer: "手机".into(),
            dir: Direction::In,
        });
    }
    let v = serde_json::to_value(FromSync::TransferState {
        id: "t1".into(),
        state: TransferState::Done,
        reason: None,
        name: "a.zip".into(),
        size: 3,
        peer: "pc".into(),
        dir: Direction::Out,
    })
    .unwrap();
    assert_eq!(v["state"], "done");
    assert!(v.get("reason").is_none());
    assert_eq!(
        (&v["name"], &v["size"], &v["peer"], &v["dir"]),
        (&"a.zip".into(), &3.into(), &"pc".into(), &"out".into())
    );
    assert_eq!(serde_json::to_value(Direction::In).unwrap(), "in");
}

#[test]
fn transfer_ops_parse() {
    for (s, op) in [
        ("transfer_accept", Op::TransferAccept),
        ("transfer_reject", Op::TransferReject),
        ("transfer_cancel", Op::TransferCancel),
        ("transfer_list", Op::TransferList),
        ("transfer_send", Op::TransferSend),
        ("transfer_clear", Op::TransferClear),
    ] {
        assert_eq!(Op::parse(s), Some(op));
    }
    roundtrip(ToSync::Command {
        id: 1,
        op: Op::TransferSend,
        args: json!({"peer": "d1", "path": "/tmp/a.bin"}),
    });
}

#[test]
fn any_file_follows_feature() {
    assert_eq!(ANY_FILE, cfg!(feature = "any-file"));
}

#[test]
fn transfer_ops_are_recognised() {
    for op in [
        Op::TransferAccept,
        Op::TransferReject,
        Op::TransferCancel,
        Op::TransferList,
        Op::TransferSend,
        Op::TransferClear,
    ] {
        assert!(is_transfer_op(op), "{op:?}");
    }
    for op in [Op::ClipPeers, Op::ClipFetchImage, Op::SyncNow, Op::PairJoin] {
        assert!(!is_transfer_op(op), "{op:?}");
    }
    assert_eq!(TRANSFER_DISABLED, "互传文件功能未启用");
}

#[test]
fn transfer_size_text_picks_unit() {
    assert_eq!(transfer_size_text(0), "0 B");
    assert_eq!(transfer_size_text(1023), "1023 B");
    assert_eq!(transfer_size_text(1024), "1 KB");
    assert_eq!(transfer_size_text(1536), "2 KB");
    assert_eq!(transfer_size_text(1024 * 1024 - 1), "1024 KB");
    assert_eq!(transfer_size_text(1024 * 1024), "1.0 MB");
    assert_eq!(transfer_size_text(25 * 1024 * 1024 + 512 * 1024), "25.5 MB");
    assert_eq!(transfer_size_text(1 << 30), "1.00 GB");
    assert_eq!(transfer_size_text(2 << 30), "2.00 GB");
}

#[test]
fn transfer_pending_text_names_device_file_and_size() {
    assert_eq!(
        transfer_pending_text("我的手机", "相册.zip", 30 * 1024 * 1024, false),
        "我的手机 要发送 相册.zip（30.0 MB）"
    );
    assert_eq!(
        transfer_pending_text("办公室电脑", "setup.exe", 2048, true),
        "办公室电脑 要发送 setup.exe（2 KB），可能是可执行文件，请确认来源"
    );
    // 设备名为空时不留空洞
    assert_eq!(
        transfer_pending_text("  ", "a.bin", 10, false),
        "对方设备 要发送 a.bin（10 B）"
    );
}

#[test]
fn transfer_id_plain_only_allows_safe_chars() {
    for ok in ["pc-1-1733450000000-0a1f", "a", "dev_2.x-1-ffff"] {
        assert!(transfer_id_is_plain(ok), "{ok}");
    }
    let long = "a".repeat(161);
    for bad in [
        "",
        "a b",
        "a\"b",
        "--page",
        "-x",
        "a;b",
        "a\nb",
        "设备-1",
        long.as_str(),
    ] {
        assert!(!transfer_id_is_plain(bad), "{bad:?}");
    }
    assert!(transfer_id_is_plain(&"a".repeat(160)));
}
