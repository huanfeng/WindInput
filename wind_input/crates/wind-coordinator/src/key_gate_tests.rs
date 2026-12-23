use super::*;
use wind_config::Config;

fn coord() -> std::sync::Arc<Coordinator> {
    let mut cfg = Config::default();
    cfg.input.default.chinese_mode = true;
    cfg.input.symbol.smart_mode = false;
    Coordinator::new_headless(cfg, None)
}

/// 透传用哪份集合，取决于当下标点态。必须写在 crate 内部：`tests/` 够不着 `state`，在那边
/// 写就是永远走中文态分支的假护栏。用 `'` 判：中文态转 `‘`/`’` 必须吃，英文态该透传。
#[test]
fn passthrough_set_follows_punct_mode() {
    let c = coord();
    let quote = KeyProbe::new(keymap::VK_QUOTE);

    c.state.lock().unwrap().chinese_punct = true;
    assert!(
        c.should_handle_key(&quote),
        "中文标点态下 `'` 要转中文引号，必须吃"
    );

    c.state.lock().unwrap().chinese_punct = false;
    assert!(
        !c.should_handle_key(&quote),
        "英文标点态下 `'` 产物即原样，吃了也只能原样吐回，应透传"
    );
}

/// 全角闸门优先于集合：两个标点态下都必须吃。
#[test]
fn full_width_overrides_passthrough_in_both_punct_modes() {
    let c = coord();
    let quote = KeyProbe::new(keymap::VK_QUOTE);
    for punct in [true, false] {
        {
            let mut s = c.state.lock().unwrap();
            s.chinese_punct = punct;
            s.full_width = true;
        }
        assert!(
            c.should_handle_key(&quote),
            "全角下 `'` 要出全角形，必须吃（chinese_punct={punct}）"
        );
    }
}

/// 没有前置闸门的宿主（Linux / macOS）把每个键都送进 `handle_key_event`：空闲 Esc 必须
/// 透传，否则浏览器 Vimium 一类收不到（GH#209）；有编码时仍是取消组合。
#[test]
fn escape_passes_through_without_a_session() {
    use wind_bridge::handler::{KeyAction, KeyEventData, MessageHandler};
    let esc = KeyEventData {
        key_code: keymap::VK_ESCAPE,
        scan_code: 0,
        modifiers: 0,
        event_type: wind_ipc::protocol::EVENT_KEY_DOWN,
        toggles: 0,
        event_seq: 0,
        prev_char: 0,
        seq_char: 0,
    };
    let c = coord();
    let act = c.handle_key_event(&esc);
    assert!(
        matches!(act, KeyAction::PassThrough),
        "空闲 Esc 应透传，实际: {act:?}"
    );

    c.state.lock().unwrap().input_buffer = "ni".into();
    let act = c.handle_key_event(&esc);
    assert!(
        matches!(act, KeyAction::ClearComposition),
        "有编码时 Esc 应取消组合，实际: {act:?}"
    );
    assert!(c.state.lock().unwrap().input_buffer.is_empty());
}

fn esc_down(modifiers: u32) -> wind_bridge::handler::KeyEventData {
    wind_bridge::handler::KeyEventData {
        key_code: keymap::VK_ESCAPE,
        scan_code: 0,
        modifiers,
        event_type: wind_ipc::protocol::EVENT_KEY_DOWN,
        toggles: 0,
        event_seq: 0,
        prev_char: 0,
        seq_char: 0,
    }
}

/// 有前置闸门的宿主（Windows DLL）只在自认有会话时才转发 Esc：服务端空闲却收到它，
/// 说明 DLL 的会话位残留，必须收掉并重放，不能留着残留裸透传。
#[test]
fn idle_escape_resyncs_a_gated_host() {
    use wind_bridge::handler::KeyAction;
    let c = coord();
    let esc = esc_down(0);

    let act = c.resync_host_on_idle_escape(&esc, KeyAction::PassThrough, true);
    assert!(
        matches!(act, KeyAction::ClearCompositionThenPassThrough),
        "有闸门的宿主应收掉残留并重放，实际: {act:?}"
    );
    let act = c.resync_host_on_idle_escape(&esc, KeyAction::PassThrough, false);
    assert!(
        matches!(act, KeyAction::PassThrough),
        "没有闸门的宿主保持裸透传，实际: {act:?}"
    );
}

/// 只管「空闲 + 裸 Esc + 透传」：别的键、带 Ctrl/Alt、有会话、已有结论的动作都不改判。
#[test]
fn idle_escape_resync_leaves_everything_else_alone() {
    use wind_bridge::handler::KeyAction;
    let c = coord();
    let mut other = esc_down(0);
    other.key_code = keymap::VK_BACK;
    for (what, data) in [
        ("退格", other),
        ("Ctrl+Esc", esc_down(wind_ipc::protocol::MOD_CTRL)),
    ] {
        let act = c.resync_host_on_idle_escape(&data, KeyAction::PassThrough, true);
        assert!(matches!(act, KeyAction::PassThrough), "{what}: {act:?}");
    }
    let act = c.resync_host_on_idle_escape(&esc_down(0), KeyAction::Consumed, true);
    assert!(
        matches!(act, KeyAction::Consumed),
        "已吃下的不改判: {act:?}"
    );

    c.state.lock().unwrap().input_buffer = "ni".into();
    let act = c.resync_host_on_idle_escape(&esc_down(0), KeyAction::PassThrough, true);
    assert!(
        matches!(act, KeyAction::PassThrough),
        "有会话不改判: {act:?}"
    );
}

/// 引擎重建会丢弃进行中的输入：有会话时要通知宿主收组合，且服务端不留半截状态。
#[test]
fn engine_change_drops_the_whole_session() {
    let c = coord();
    assert!(!c.drop_session_on_engine_change(), "空闲时不必通知宿主");
    {
        let mut s = c.state.lock().unwrap();
        s.input_buffer = "hao".into();
        s.committed_text = "你".into();
        s.preedit = "你hao".into();
    }
    assert!(c.drop_session_on_engine_change(), "有会话时要通知宿主");
    assert!(!c.has_active_session());
    assert!(c.state.lock().unwrap().preedit.is_empty());
}
