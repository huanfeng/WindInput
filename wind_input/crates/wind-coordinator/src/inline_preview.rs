//! 嵌入高亮候选在光标处（`[ui.candidate.inline_highlight]`）：把当前高亮候选放进宿主组合串预览。
//!
//! 只是按键出口的显示层加工，与占位符、音节分隔符替换同处一站（[`Coordinator::present_composition`]）：
//! 不改状态、不改上屏语义，空格上屏的就是预览的那条（同一个高亮下标，同一个显示文本函数）；
//! 也不改编码显示方式，编码在哪仍由 `preedit_display` 决定，本模块只决定光标处放什么。
//!
//! 翻页、移高亮、单字开关等键只改候选不改编码，按键逻辑回的是 `Consumed`，宿主组合串不会刷新。
//! 故这里记下最近一次发给宿主的组合串，预览变了就把 `Consumed` 改成带新预览的组合更新。
//! 设计与平台差异见 docs/design/inline-first-candidate.md。

use std::sync::Mutex;

use wind_bridge::handler::{KeyAction, KeyEventData, MessageHandler};
use wind_ipc::protocol::EVENT_KEY_DOWN;

use wind_config::app_compat::PlaceholderChar;
use wind_config::{InlineHighlightContent, InlineHighlightTiming};

use crate::coordinator::{Coordinator, State};

/// 这一刻光标处要嵌入的内容。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct InlinePreview {
    /// 高亮候选的显示文本。
    pub(crate) text: String,
    /// 保留组合串里的编码、预览接在后面；否则组合串只放预览。
    pub(crate) keep_code: bool,
}

/// 最近一次发给宿主的组合串（显示层加工前）与当时带的预览。
///
/// 只在开关打开时维护；关着时恒空，出口零额外开销。
#[derive(Debug, Default)]
pub(crate) struct InlinePreviewMemo {
    /// 组合串与光标（UTF-16）。`None` = 宿主里没有我们的组合。
    code: Option<(String, u32)>,
    /// 上面那份组合串发出时附带的预览。
    shown: Option<InlinePreview>,
}

/// 占位组合（空格 / ZWSP / U+2800）：光标须在它前面，见 `COMPOSITION_PLACEHOLDER`。
fn is_placeholder(text: &str) -> bool {
    [
        PlaceholderChar::Space,
        PlaceholderChar::Zwsp,
        PlaceholderChar::Blank,
    ]
    .iter()
    .any(|p| p.as_str() == text)
}

pub(crate) type InlinePreviewCell = Mutex<InlinePreviewMemo>;

impl Coordinator {
    /// 当前该嵌入的预览；不该嵌入时 `None`。
    ///
    /// 取高亮候选而非第 0 条：翻页、移高亮之后空格上屏的是高亮项，预览要与之一致。
    pub(crate) fn inline_highlight_preview(&self) -> Option<InlinePreview> {
        let cfg = &self.rt().config.ui.candidate.inline_highlight;
        if !cfg.enabled {
            return None;
        }
        let timing_ok = match InlineHighlightTiming::from_config(&cfg.timing) {
            InlineHighlightTiming::Always => true,
            InlineHighlightTiming::Hidden => self.candidate_window_hidden(),
            // 「看得到编码」才嵌：编码归候选窗（宿主压制时编码被收回光标处，不算），且窗没被隐藏。
            InlineHighlightTiming::CodeInWindow => {
                !self.preedit_in_app_effective() && !self.candidate_window_hidden()
            }
        };
        if !timing_ok {
            return None;
        }
        let code_candidate = InlineHighlightContent::from_config(&cfg.content)
            == InlineHighlightContent::CodeCandidate;
        let association = cfg.association;
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        self.inline_highlight_preview_locked(&state, code_candidate, association)
    }

    fn inline_highlight_preview_locked(
        &self,
        state: &State,
        code_candidate: bool,
        association: bool,
    ) -> Option<InlinePreview> {
        if state.candidates.is_empty() || state.menu_open || state.add_word_active {
            return None;
        }
        // 盲打藏编码时：组合串要留空，嵌什么候选都会把「看不见」破掉，见 `blind_typing`。
        if self.blind_code_hidden(state) {
            return None;
        }
        let assoc = state.assoc_active();
        if assoc && !association {
            return None;
        }
        let gi = self
            .highlighted_global_index(state)
            .min(state.candidates.len() - 1);
        let text = self.cand_display_text(state, &state.candidates[gi]);
        if text.is_empty() {
            return None;
        }
        // 联想态的组合串是占位符，没有编码可留。
        let keep_code = code_candidate && !assoc;
        // 只显示候选时组合串整个换掉，分步选词已转换的前缀要补回来：空格上屏的是「前缀 + 候选」。
        let text = if keep_code || state.committed_text.is_empty() {
            text
        } else {
            format!("{}{text}", self.maybe_convert(state, &state.committed_text))
        };
        Some(InlinePreview { text, keep_code })
    }

    /// 宿主里还挂着我们的组合吗。重发组合串前必须过这一道：会话可能已经在按键路径之外结束
    /// （失焦、鼠标点选、命令、联想计时收起），记下的组合串那时已经作废。
    fn has_session(&self) -> bool {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        Self::has_input_session(&state)
    }

    /// 宿主组合串在按键出口之外被改写（推送通路）时调用：记下的组合串不再是宿主里那份。
    pub(crate) fn forget_inline_preview(&self) {
        let mut memo = self
            .inline_preview
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        memo.code = None;
        memo.shown = None;
    }

    /// 按键出口的组合串显示层加工：占位符 / 音节分隔符 / 嵌入高亮候选。
    ///
    /// 必须是出口最后一步：之前的各道改判看的都是逻辑上的组合串。
    pub(crate) fn present_composition(&self, data: &KeyEventData, action: KeyAction) -> KeyAction {
        let placeholder = self.preedit_uses_placeholder();
        if !self.rt().config.ui.candidate.inline_highlight.enabled {
            self.forget_inline_preview();
            return self.decorate_composition(action, placeholder, None);
        }
        let preview = self.inline_highlight_preview();
        // 先于记账锁取：推送通路可能持 state 锁来清记账，这里反过来嵌套就成环。
        let replay = data.event_type == EVENT_KEY_DOWN
            && matches!(action, KeyAction::Consumed)
            && self.has_session();
        let action = {
            let mut memo = self
                .inline_preview
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let action = match (&action, &memo.code) {
                // 只在 keydown 上改判：keyup 的 Consumed 在各平台都不触碰组合区。
                (KeyAction::Consumed, Some((code, caret))) if replay && memo.shown != preview => {
                    KeyAction::UpdateComposition {
                        text: code.clone(),
                        caret_pos: if is_placeholder(code) { 0 } else { *caret },
                    }
                }
                _ => action,
            };
            match action.composition_code() {
                Some((code, caret)) => {
                    memo.code = Some((code.to_string(), caret));
                    memo.shown = preview.clone();
                }
                None if matches!(action, KeyAction::Consumed | KeyAction::NotHandled) => {}
                None => {
                    memo.code = None;
                    memo.shown = None;
                }
            }
            action
        };
        self.decorate_composition(action, placeholder, preview.as_ref())
    }

    /// 编码 + 高亮候选时编码照样进光标处，与 `preedit_display` 无关（那是用户在这里的显式选择）；
    /// 只显示高亮候选时组合串整个换成预览。
    fn decorate_composition(
        &self,
        action: KeyAction,
        placeholder: bool,
        preview: Option<&InlinePreview>,
    ) -> KeyAction {
        match preview {
            Some(p) if p.keep_code => {
                let action = match self.syllable_separator() {
                    Some(sep) => action.with_syllable_separator(&sep),
                    None => action,
                };
                action.with_inline_preview(&p.text, true)
            }
            Some(p) => action.with_inline_preview(&p.text, false),
            None if placeholder => {
                action.with_composition_placeholder(self.composition_placeholder())
            }
            None => match self.syllable_separator() {
                Some(sep) => action.with_syllable_separator(&sep),
                None => action,
            },
        }
    }
}

#[cfg(test)]
#[path = "inline_preview_tests.rs"]
mod tests;
