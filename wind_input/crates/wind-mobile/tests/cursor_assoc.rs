//! 光标联想走移动端门面的全链路：`key_down` / `select_candidate` 自己跟踪光标前文，
//! 宿主的异步回报（`cursor_moved`）据此区分「自己上屏的回声」与「用户挪了光标」，
//! 候选经界面回调推给宿主。
//!
//! 只放这一个测试：`MobileCore::new` 会写进程环境变量，同进程并行跑多个会互相干扰。

#![cfg(target_os = "linux")]

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use wind_mobile::{CandidateFrame, EditOp, InputStatus, MobileCore, MobileEventSink};

#[derive(Default)]
struct Sink {
    frames: AtomicUsize,
    hides: AtomicUsize,
}

impl MobileEventSink for Sink {
    fn on_candidates(&self, _: CandidateFrame) {
        self.frames.fetch_add(1, Ordering::SeqCst);
    }
    fn on_hide_candidates(&self) {
        self.hides.fetch_add(1, Ordering::SeqCst);
    }
    fn on_status(&self, _: InputStatus) {}
    fn on_toast(&self, _: String) {}
}

/// 界面回调由后台泵线程推送，到达有延迟：等到条件成立（最多 5 秒）
fn eventually(what: &str, cond: impl Fn() -> bool) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while !cond() {
        assert!(std::time::Instant::now() < deadline, "等不到：{what}");
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

fn committed(ops: &[EditOp]) -> String {
    ops.iter()
        .filter_map(|op| match op {
            EditOp::Commit(t) => Some(t.as_str()),
            _ => None,
        })
        .collect()
}

#[test]
fn cursor_assoc_through_mobile_facade() {
    let data_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../build_dev/data");
    if !(data_dir.join("config.toml").exists()
        && data_dir.join("schemas/wubi86.schema.toml").exists())
    {
        let msg = format!("缺少默认数据 {}", data_dir.display());
        if std::env::var_os("CI").is_some() {
            eprintln!("跳过：{msg}（CI 环境）");
            return;
        }
        panic!("{msg}，本地不允许跳过（设 CI 环境变量可跳过）");
    }
    let user_root = std::env::temp_dir().join(format!("wind-mobile-cursor-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&user_root);
    std::fs::create_dir_all(&user_root).unwrap();
    let sink = Arc::new(Sink::default());
    let core = MobileCore::new(
        &data_dir,
        &user_root,
        &user_root.join(".local"),
        "wubi86",
        sink.clone(),
    );
    core.debug_coordinator().prewarm_indexes();
    assert!(
        core.debug_coordinator()
            .debug_wait_assoc_bigram(std::time::Duration::from_secs(10))
    );
    core.focus_gained();
    core.set_preceding_text("我们".into());

    // 打字上屏（五笔「今天」，满码可能自动上屏）：宿主回报的新光标前文是回声，什么都不做
    let mut text = String::new();
    for ch in "wygd".chars() {
        text += &committed(&core.key_down(ch.to_ascii_uppercase() as u32, 0).ops);
    }
    if text.is_empty() {
        text = committed(&core.select_candidate(0).ops);
    }
    assert_eq!(text, "今天");
    let assoc_after_commit = core.candidates(0, 9).items;
    std::thread::sleep(std::time::Duration::from_millis(300));
    let frames = sink.frames.load(Ordering::SeqCst);
    assert!(!core.cursor_moved(format!("我们{text}"), String::new(), false));
    std::thread::sleep(std::time::Duration::from_millis(300));
    assert_eq!(
        sink.frames.load(Ordering::SeqCst),
        frames,
        "回声不该重推候选"
    );
    assert_eq!(core.candidates(0, 9).items, assoc_after_commit);

    // 用户点到别处「他们明天|去公园」：按新位置出联想并推给宿主，不给后文开头的「去」
    // （光标前文与核心跟踪的完全相同就分不出挪没挪，那只会是点在原地，宿主不会回报）
    assert!(core.cursor_moved("他们明天".into(), "去公园".into(), false));
    eventually("推候选帧", || {
        sink.frames.load(Ordering::SeqCst) > frames
    });
    let shown = core.candidates(0, 9).items;
    assert!(!shown.is_empty());
    assert!(
        !shown.iter().any(|s| "去公园".starts_with(s.as_str())),
        "{shown:?}"
    );

    // 选中光标联想：插在光标处，随后的回报是回声
    let pick = committed(&core.select_candidate(0).ops);
    assert_eq!(pick, shown[0]);
    assert!(!core.cursor_moved(format!("他们明天{pick}"), "去公园".into(), false));

    // 选中一段文字：不出联想，旧联想收掉
    let hides = sink.hides.load(Ordering::SeqCst);
    assert!(!core.cursor_moved("我们".into(), "今天".into(), true));
    assert!(core.candidates(0, 9).items.is_empty());
    eventually("收联想通知宿主", || {
        sink.hides.load(Ordering::SeqCst) > hides
    });
    let _ = std::fs::remove_dir_all(&user_root);
}
