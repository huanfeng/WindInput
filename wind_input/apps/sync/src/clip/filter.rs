//! 发送前过滤（设计 docs/design/sync-clipboard.md §4）：密码管理器标记、空白、超长、
//! 与上次发出相同、与刚收到 / 刚写入系统剪贴板的内容相同（防回弹）都不发。

use std::hash::{DefaultHasher, Hash, Hasher};

/// 单条文本上限（字节）。
pub const MAX_TEXT: usize = 16 * 1024;

/// 监听侧随一次复制给出的标记。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CopyFlags {
    /// 来源标记了「不要同步 / 不进历史」（密码管理器等）。
    pub excluded: bool,
}

/// 内容指纹，只用于本进程内比对「是不是刚收到的那条」，不落盘、不外发。
pub fn text_hash(text: &str) -> u64 {
    let mut h = DefaultHasher::new();
    text.hash(&mut h);
    h.finish()
}

pub fn should_send(
    text: &str,
    flags: CopyFlags,
    last_sent: Option<&str>,
    last_received_hash: Option<u64>,
) -> bool {
    !flags.excluded
        && !text.trim().is_empty()
        && text.len() <= MAX_TEXT
        && last_sent != Some(text)
        && last_received_hash != Some(text_hash(text))
}

#[cfg(test)]
#[path = "filter_tests.rs"]
mod tests;
