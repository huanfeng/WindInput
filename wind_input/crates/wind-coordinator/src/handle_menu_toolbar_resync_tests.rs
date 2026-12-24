use super::*;
use crate::coordinator::Coordinator;
use std::sync::mpsc::Receiver;
use wind_bridge::handler::MessageHandler;
use wind_ipc::protocol::ext_kind;

/// 已声明面板能力的 addon（同 `linux_panel_tests::coord`）。
fn coord() -> (std::sync::Arc<Coordinator>, Receiver<UiCommand>) {
    let (c, rx) = Coordinator::new_headless_with_ui(Config::default(), None);
    c.handle_ext(ext_kind::HOST_DISPLAY, br#"{"panels":true}"#);
    (c, rx)
}

fn drain(rx: &Receiver<UiCommand>) -> Vec<UiCommand> {
    rx.try_iter().collect()
}

/// 应用窗口被拖到另一块屏、焦点没变：下一次下发候选时工具栏跟着换屏，且换屏命令排在
/// `UpdateCandidates` 之前（跟随工具栏的候选窗同一轮就拿到新位置）。同屏连打零下发，不抖。
#[test]
fn candidate_update_resyncs_toolbar_monitor_without_focus_change() {
    let is_tb = |m: &UiCommand| {
        matches!(
            m,
            UiCommand::SetToolbarAnchor { .. } | UiCommand::SetToolbarCorner { .. }
        )
    };
    let (c, rx) = coord();
    c.handle_ext(
        ext_kind::HOST_DISPLAY,
        br#"{"output":"HDMI-1","work":[0,0,1920,1080]}"#,
    );
    c.sync_toolbar_monitor();
    {
        let mut st = c.state.lock().unwrap();
        st.candidates = vec![wind_candidate::Candidate {
            text: "测".into(),
            ..Default::default()
        }];
        st.input_buffer = "ce".into();
    }
    drain(&rx);

    // 同屏打字：不重发工具栏位置。
    c.notify_ui_update(&c.state.lock().unwrap());
    assert!(!drain(&rx).iter().any(is_tb), "同屏不该重发工具栏位置");

    // 窗口挪到 DP-1（addon 随光标报新输出，没有焦点事件）。
    c.handle_ext(
        ext_kind::HOST_DISPLAY,
        br#"{"output":"DP-1","work":[1920,0,3840,1080]}"#,
    );
    drain(&rx);
    c.notify_ui_update(&c.state.lock().unwrap());
    let cmds = drain(&rx);
    let tb = cmds
        .iter()
        .position(is_tb)
        .expect("换屏后打字要把工具栏挪过去");
    if let Some(uc) = cmds
        .iter()
        .position(|m| matches!(m, UiCommand::UpdateCandidates { .. }))
    {
        assert!(tb < uc, "工具栏换屏必须先于 UpdateCandidates");
    }
    c.notify_ui_update(&c.state.lock().unwrap());
    assert!(!drain(&rx).iter().any(is_tb), "换屏只发一次");
}
