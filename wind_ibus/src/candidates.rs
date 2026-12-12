//! 候选快照 → IBus `LookupTable`。
//!
//! 服务端 `CMD_UIELEMENT_QUERY` 的应答只带**当页**（`items` 即当前页、`selected` 是页内下标），
//! 与 `page_size` 一起原样转成 IBus 候选表：页数恒 1，翻页交给服务端做
//! （IBus 的翻页按钮事件会回到 `page_up` / `page_down`）。

use librush::ibus::LookupTable;
use wind_ipc::protocol::UiElementPage;

/// IBus 候选表每页上限（librush / libibus 校验 1..=16）。
/// 只约束本前端的显示与分页，不改核心配置：
/// 核心按 `ui.candidate.per_page` 分页，超过 16 条时本前端截断。
pub const MAX_PAGE_SIZE: u32 = 16;

/// 快照 → 候选表；空页返回 `None`（调用方据此隐藏候选窗）。
///
/// `comments` 与 `page.items` 一一对应：非空注释以两个空格拼在候选文本后面。
/// IBus 候选表没有注释列，拼进显示文本是唯一能让面板显示灰字注释的办法；
/// 上屏走的是页内下标（`CMD_CANDIDATE_SELECT`），显示文本变长不影响选词。
pub fn build_lookup_table(page: &UiElementPage, comments: &[String]) -> Option<LookupTable> {
    if page.items.is_empty() {
        return None;
    }
    let page_size = page
        .page_size
        .max(page.items.len() as u32)
        .clamp(1, MAX_PAGE_SIZE);
    let items: Vec<String> = page
        .items
        .iter()
        .take(MAX_PAGE_SIZE as usize)
        .enumerate()
        .map(|(i, text)| {
            let comment = comments.get(i).map(String::as_str).unwrap_or("").trim();
            if comment.is_empty() {
                text.clone()
            } else {
                format!("{text}  {comment}")
            }
        })
        .collect();
    let selected = page.selected.min(items.len() as u32 - 1);
    let mut table = LookupTable::new(items, page_size, true, false).ok()?;
    table.set_cursor_pos(selected as i64);
    Some(table)
}

#[cfg(test)]
#[path = "candidates_tests.rs"]
mod tests;
