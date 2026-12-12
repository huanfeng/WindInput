//! 推送与按键路径共用显示上下文的回归测试。

use super::*;

fn shared_context() -> Arc<Mutex<EngineContext>> {
    Arc::new(Mutex::new(EngineContext::default()))
}

#[test]
fn push_preedit_updates_are_deduplicated() {
    // 相同组合重复推送不能再发信号，否则宿主会重排文本。
    let ctx = shared_context();
    assert_eq!(
        set_shared_preedit(&ctx, "ni".into()),
        PreeditChange::Show("ni".into())
    );
    assert_eq!(set_shared_preedit(&ctx, "ni".into()), PreeditChange::None);
    assert_eq!(clear_shared_preedit(&ctx), PreeditChange::Hide);
    assert_eq!(clear_shared_preedit(&ctx), PreeditChange::None);
}

#[test]
fn key_path_observes_push_side_state() {
    // 推送已经清掉的组合，按键路径不能再次清；反过来也一样。
    let push_side = shared_context();
    let key_side = Arc::clone(&push_side);
    assert_eq!(
        set_shared_preedit(&push_side, "hao".into()),
        PreeditChange::Show("hao".into())
    );
    assert!(
        key_side
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear_composition()
    );
    assert_eq!(clear_shared_preedit(&push_side), PreeditChange::None);
}

#[test]
fn empty_push_composition_hides_only_once() {
    let ctx = shared_context();
    set_shared_preedit(&ctx, "n".into());
    assert_eq!(set_shared_preedit(&ctx, String::new()), PreeditChange::Hide);
    assert_eq!(set_shared_preedit(&ctx, String::new()), PreeditChange::None);
}
