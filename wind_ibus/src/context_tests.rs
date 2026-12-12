//! `context.rs` 的去重记账测试。

use super::*;

#[test]
fn same_composition_is_not_reported_twice() {
    let mut ctx = EngineContext::default();
    assert!(ctx.set_composition("ni".into()));
    assert!(!ctx.set_composition("ni".into()), "编码没变不应重发");
    assert!(ctx.set_composition("nihao".into()));
    assert!(ctx.has_composition());
}

#[test]
fn empty_text_clears_but_only_reports_once() {
    let mut ctx = EngineContext::default();
    ctx.set_composition("ni".into());
    assert!(ctx.set_composition(String::new()));
    assert!(!ctx.has_composition());
    assert!(!ctx.clear_composition(), "已经空了就不用再发清除");
}

#[test]
fn deactivate_resets_everything() {
    let mut ctx = EngineContext::default();
    ctx.activate();
    ctx.set_composition("ni".into());
    ctx.set_candidates_visible(true);
    ctx.deactivate();
    assert!(!ctx.is_active());
    assert!(!ctx.has_composition());
    assert!(!ctx.candidates_visible());
}

#[test]
fn candidate_visibility_is_edge_triggered() {
    let mut ctx = EngineContext::default();
    assert!(ctx.set_candidates_visible(true));
    assert!(!ctx.set_candidates_visible(true));
    assert!(ctx.set_candidates_visible(false));
}
