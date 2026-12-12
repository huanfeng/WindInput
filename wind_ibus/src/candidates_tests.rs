//! `candidates.rs` 的候选表构造测试。

use super::*;

fn page(items: &[&str], selected: u32, page_size: u32) -> UiElementPage {
    UiElementPage {
        items: items.iter().map(|s| s.to_string()).collect(),
        selected,
        page_size,
        current_page: 0,
    }
}

#[test]
fn empty_page_means_hidden_window() {
    assert!(build_lookup_table(&page(&[], 0, 5), &[]).is_none());
}

#[test]
fn page_size_covers_all_items() {
    let table = build_lookup_table(&page(&["你", "尼", "泥"], 2, 5), &[]).unwrap();
    assert_eq!(table.candidates().len(), 3);
    assert!(table.page_size() >= 3, "所有候选必须在同一页");
    assert_eq!(table.cursor_pos(), 2);
}

#[test]
fn oversized_page_is_clamped_to_one_consistent_page() {
    // 旧核心不认识页长声明，仍按配置给 20 条：前端只构造 16 条单页并夹住高亮，
    // 不让 IBus 再自行分页（新核心按声明 16 切页，见 engine::declare_page_limit）。
    let table = build_lookup_table(&page(&["a"; 20], 19, 20), &[]).unwrap();
    assert_eq!(table.candidates().len(), MAX_PAGE_SIZE as usize);
    assert_eq!(table.page_size(), MAX_PAGE_SIZE);
    assert_eq!(table.cursor_pos(), MAX_PAGE_SIZE - 1);
}

/// 注释拼进候选显示文本，空注释不留下多余空格；上屏仍按页内下标，不受影响。
#[test]
fn comments_are_appended_to_display_text() {
    let table = build_lookup_table(
        &page(&["你", "尼", "泥"], 0, 5),
        &["wqiy".into(), "".into(), "  nx  ".into()],
    )
    .unwrap();
    assert_eq!(table.candidates()[0], "你  wqiy");
    assert_eq!(table.candidates()[1], "尼");
    assert_eq!(table.candidates()[2], "泥  nx");
}
