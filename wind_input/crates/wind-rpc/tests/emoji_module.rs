//! 单独进程隔离配置路径缓存。并发请求共用同一个服务实例。
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicUsize, Ordering},
};
use wind_config::Config;

use serde_json::{Value, json};
use wind_ipc::rpc::Request;
use wind_rpc::{CoreRpc, DispatchState, dispatch};

/// 模拟宿主先读配置、再发布运行时快照的两个阶段。
#[derive(Default)]
struct StubCore {
    live: Mutex<Option<Config>>,
    applying: AtomicUsize,
    peak: AtomicUsize,
}

impl CoreRpc for StubCore {
    fn is_chinese_mode(&self) -> bool {
        true
    }
    fn active_schema_id(&self) -> String {
        "wubi86".into()
    }
    fn apply_config(&self) -> bool {
        let active = self.applying.fetch_add(1, Ordering::SeqCst) + 1;
        self.peak.fetch_max(active, Ordering::SeqCst);
        let snapshot = Config::load(Config::data_dir().as_deref()).unwrap();
        if self.live.lock().unwrap().is_none() {
            // 放大旧快照最后发布的时间窗口。断言只看结果和最大并发数。
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        *self.live.lock().unwrap() = Some(snapshot);
        self.applying.fetch_sub(1, Ordering::SeqCst);
        false
    }
}

fn call(state: &DispatchState, method: &str, params: Value) -> Result<Value, String> {
    let r = dispatch(
        state,
        Request {
            version: 1,
            id: 1,
            method: method.to_string(),
            params,
        },
    );
    match (r.result, r.error) {
        (Some(v), None) => Ok(v),
        (_, Some(e)) => Err(e),
        _ => panic!("既无 result 也无 error"),
    }
}

// 多窗口并发时磁盘与运行时必须一致；过期或降级的配置不得覆盖当前值。
#[test]
fn emoji_module_updates_preserve_other_windows() {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root = std::env::temp_dir().join(format!("wind-switch-{}-{stamp}", std::process::id()));
    let user = root.join("userdata");
    std::fs::create_dir(&root).unwrap();
    std::fs::create_dir(root.join("data")).unwrap();
    std::fs::write(root.join("portable_mode"), "").unwrap();
    // SAFETY: 这是独立测试进程，在启动线程和初始化路径前设置。
    unsafe {
        std::env::set_var("WIND_INSTALL_ROOT", &root);
    }
    assert_eq!(wind_config::Config::user_config_dir(), Some(user.clone()));
    std::fs::create_dir_all(user.join("emoji")).unwrap();
    for id in ["甲", "乙"] {
        std::fs::write(user.join(format!("emoji/{id}.txt")), "测试\t🔎\n").unwrap();
    }
    let file = user.join("config.toml");
    std::fs::write(&file, "[input.emoji.modules]\nexisting = true\n").unwrap();
    let core = Arc::new(StubCore::default());
    let state = DispatchState::new(core.clone(), "dev").unwrap();
    let enable = |id: &str| {
        call(
            &state,
            "config.setEmojiModule",
            json!({"id":id,"expected":false,"enabled":true}),
        )
    };
    let barrier = std::sync::Barrier::new(2);
    std::thread::scope(|s| {
        for id in ["甲", "乙"] {
            let start = &barrier;
            let send = &enable;
            s.spawn(move || {
                start.wait();
                assert_eq!(send(id).unwrap()["enabled"], true);
            });
        }
    });
    let values = call(
        &state,
        "config.getItem",
        json!({"key":"input.emoji.modules"}),
    )
    .unwrap();
    for id in ["甲", "乙", "existing"] {
        assert_eq!(values["value"][id], true);
    }
    assert_eq!(core.peak.load(Ordering::SeqCst), 1, "热重载不能相互覆盖");
    {
        let live = core.live.lock().unwrap();
        let emoji = &live.as_ref().unwrap().input.emoji;
        assert!(emoji.module_enabled("甲") && emoji.module_enabled("乙"));
    }
    let before = std::fs::read(&file).unwrap();
    assert!(enable("甲").unwrap_err().contains("开关状态有变化"));
    assert!(enable("frost_emoji").is_err());
    assert!(enable("不存在").is_err());
    std::fs::create_dir_all(root.join("data/emoji")).unwrap();
    std::fs::write(root.join("data/emoji/非用户表.txt"), "测试\tA\n").unwrap();
    assert!(enable("非用户表").is_err());
    assert_eq!(std::fs::read(&file).unwrap(), before);
    call(
        &state,
        "config.setEmojiModule",
        json!({"id":"乙","expected":true,"enabled":false}),
    )
    .unwrap();
    let after = call(
        &state,
        "config.getItem",
        json!({"key":"input.emoji.modules"}),
    )
    .unwrap();
    assert_eq!(after["value"]["甲"], true);
    assert_eq!(after["value"]["乙"], false);
    let change = |next: u64| {
        call(
            &state,
            "config.setEmojiMinChars",
            json!({"expected":2, "value":next}),
        )
    };
    // 同一份初值，两个窗口只能成功一个。旧请求不可覆盖另一个窗口的决定。
    let winners = std::thread::scope(|s| {
        let first = s.spawn(|| change(1));
        let second = s.spawn(|| change(3));
        [first.join().unwrap(), second.join().unwrap()]
    });
    let mut applied = winners.iter().filter_map(|r| r.as_ref().ok());
    let next = applied.next().unwrap()["value"].as_u64().unwrap();
    assert!(next == 1 || next == 3);
    assert!(applied.next().is_none());
    assert!(
        winners
            .iter()
            .any(|r| r.as_ref().is_err_and(|e| e.contains("最少字数已")))
    );
    let persisted = std::fs::read(&file).unwrap();
    assert_eq!(
        core.live
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .input
            .emoji
            .min_word_chars,
        next as usize
    );
    assert_eq!(
        Config::load(Config::data_dir().as_deref())
            .unwrap()
            .input
            .emoji
            .min_word_chars,
        next as usize
    );
    assert_eq!(change(next).unwrap()["value"], next, "重试已完成的请求");
    assert_eq!(std::fs::read(&file).unwrap(), persisted);
    let broken = "[input.emoji]\nenabled = 'bad'\n[input.emoji.modules]\nexisting = true\n";
    std::fs::write(&file, broken).unwrap();
    assert!(enable("乙").unwrap_err().contains("配置解析失败"));
    assert!(change(1).unwrap_err().contains("配置解析失败"));
    assert_eq!(std::fs::read_to_string(&file).unwrap(), broken);
}
