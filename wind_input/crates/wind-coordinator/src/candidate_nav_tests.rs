//! 前端声明的页长上限：只改分页切法，候选本身不增不减。

use super::*;
use wind_candidate::Candidate;
use wind_ipc::protocol::{UIELEMENT_ACTION_SET_PAGE_SIZE, UIELEMENT_MAX_ITEMS};

fn candidates(n: usize, group_members: bool) -> Vec<Candidate> {
    (0..n)
        .map(|i| Candidate {
            text: format!("c{i}"),
            group_template: if group_members {
                "$SS".into()
            } else {
                String::new()
            },
            ..Default::default()
        })
        .collect()
}

fn coord(
    per_page: usize,
    per_page_extended: usize,
    group_per_page: usize,
) -> std::sync::Arc<Coordinator> {
    let mut cfg = wind_config::Config::default();
    cfg.ui.candidate.per_page = per_page;
    cfg.ui.candidate.per_page_extended = per_page_extended;
    cfg.input.cmdbar.group_per_page = group_per_page;
    Coordinator::new_headless_with_ui(cfg, None).0
}

#[test]
fn no_declaration_keeps_the_configured_page_size() {
    // 未声明的前端（Windows TSF / macOS）必须逐字保持上游行为：配置多少就是多少。
    let c = coord(20, 20, 20);
    assert_eq!(c.per_page(None), 20);
    assert_eq!(c.per_page(Some(ModeKind::TempEnglish)), 20);
    let mut state = c.state.lock().unwrap_or_else(|e| e.into_inner());
    state.candidates = candidates(40, true);
    assert_eq!(c.page_size(&state), 20);
}

#[test]
fn declared_limit_clamps_all_page_tiers() {
    // 普通档、扩展档、命令组共用同一个上限；只夹其中一档会让面板与翻页切法对不上。
    let c = coord(20, 20, 20);
    c.apply_uielement_action(UIELEMENT_ACTION_SET_PAGE_SIZE, 16);
    assert_eq!(c.per_page(None), 16);
    assert_eq!(c.per_page(Some(ModeKind::TempEnglish)), 16);
    let mut state = c.state.lock().unwrap_or_else(|e| e.into_inner());
    state.candidates = candidates(40, true);
    assert_eq!(c.page_size(&state), 16);
}

#[test]
fn declared_limit_keeps_tail_candidates_reachable() {
    // 40 条按声明 16 分页，第三页必须是 32..40；若快照按 16 切、翻页仍按配置 20，16..20 会跳过。
    let c = coord(20, 0, 0);
    c.apply_uielement_action(UIELEMENT_ACTION_SET_PAGE_SIZE, 16);
    let mut state = c.state.lock().unwrap_or_else(|e| e.into_inner());
    state.candidates = candidates(40, false);
    assert_eq!(c.total_pages(&state), 3);
    state.current_page = 2;
    assert_eq!(c.page_range(&state), (32, 40));
}

#[test]
fn clearing_the_declaration_restores_the_configured_page_size() {
    // 0 = 撤销声明：前端换成能显示更多条的面板时回到配置值，不留下粘滞的 16。
    let c = coord(20, 0, 0);
    c.apply_uielement_action(UIELEMENT_ACTION_SET_PAGE_SIZE, 16);
    assert_eq!(c.per_page(None), 16);
    c.apply_uielement_action(UIELEMENT_ACTION_SET_PAGE_SIZE, 0);
    assert_eq!(c.per_page(None), 20);
}

#[test]
fn declaration_is_capped_by_the_snapshot_guardrail() {
    // 声明值再大也不能突破快照条数护栏，否则一页快照装不下它自己要的条数。
    let c = coord(500, 0, 0);
    c.apply_uielement_action(UIELEMENT_ACTION_SET_PAGE_SIZE, 10_000);
    assert_eq!(c.per_page(None), UIELEMENT_MAX_ITEMS);
}
