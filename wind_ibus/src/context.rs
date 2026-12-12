//! 引擎侧的组合串与候选窗可见性记账。
//!
//! 只解决一件事：**避免发多余的 D-Bus 信号**。IBus 每次 `update_preedit_text` /
//! `update_lookup_table` 都会让宿主重排一次文本，编码没变还重复发会掉字。

/// 前端的会话状态（服务端才是输入状态的权威，这里只镜像显示层）。
#[derive(Default)]
pub struct EngineContext {
    composition: String,
    ime_active: bool,
    candidates_visible: bool,
}

impl EngineContext {
    /// 激活输入法（`enable`）。
    pub fn activate(&mut self) {
        self.ime_active = true;
    }

    /// 停用输入法（`disable`）：组合与候选一起收掉。
    pub fn deactivate(&mut self) {
        self.ime_active = false;
        self.composition.clear();
        self.candidates_visible = false;
    }

    pub fn is_active(&self) -> bool {
        self.ime_active
    }

    /// 更新组合串；返回是否真的变了（没变就不用再发预编辑信号）。
    pub fn set_composition(&mut self, text: String) -> bool {
        if text.is_empty() {
            return self.clear_composition();
        }
        if self.composition == text {
            return false;
        }
        self.composition = text;
        true
    }

    pub fn composition(&self) -> &str {
        &self.composition
    }

    pub fn has_composition(&self) -> bool {
        !self.composition.is_empty()
    }

    /// 清组合；返回之前是否有组合需要发「清除」信号。
    pub fn clear_composition(&mut self) -> bool {
        if self.composition.is_empty() {
            return false;
        }
        self.composition.clear();
        true
    }

    pub fn candidates_visible(&self) -> bool {
        self.candidates_visible
    }

    /// 记账候选窗状态；返回是否发生变化（变化才发 `update_lookup_table`）。
    pub fn set_candidates_visible(&mut self, visible: bool) -> bool {
        if self.candidates_visible == visible {
            return false;
        }
        self.candidates_visible = visible;
        true
    }
}

#[cfg(test)]
#[path = "context_tests.rs"]
mod tests;
