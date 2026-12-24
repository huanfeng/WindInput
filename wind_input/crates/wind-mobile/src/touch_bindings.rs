//! 触屏字符键的「按键 → 动作」绑定表（手机专用）。
//!
//! 电脑端 `keys.select_key_groups` / `session_actions` 是**有意**不管触屏的：触屏键盘的标点键
//! 是打字用的，不能因为电脑端配了「逗号选次选」就失灵。要在触屏上给某个键绑动作，走这里。
//!
//! 对外是一串文本（宿主设置 → [`TouchKeyBindings::parse`]），而不是几个写死的模式：
//! 以后键位自定义支持改「点按」时，同样产出这串文本就行，核心这边不用动。
//!
//! 文本格式：空白分隔的若干项，每项 `键=动作`，键是**单个字符**（键面未 Shift 的字符）。
//! 动作目前只有 `select:N`——有候选时选第 N 个候选（N 从 1 起，2 即次选）。
//! 认不出的项整项忽略，同一个键后写的覆盖先写的。例：`,=select:2 .=select:3`。

/// 触屏字符键能绑的动作。`#[non_exhaustive]`：新增动作（翻页、上屏首选……）不算破坏性改动。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum TouchKeyAction {
    /// 选候选，下标从 0 起（绑定文本里写的 `select:N` 减 1）
    SelectCandidate(usize),
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TouchKeyBindings {
    entries: Vec<(char, TouchKeyAction)>,
}

impl TouchKeyBindings {
    pub fn parse(spec: &str) -> Self {
        let mut out = Self::default();
        for item in spec.split_whitespace() {
            let mut chars = item.chars();
            let (Some(key), Some('=')) = (chars.next(), chars.next()) else {
                continue;
            };
            let Some(action) = parse_action(chars.as_str()) else {
                continue;
            };
            out.entries.retain(|(k, _)| *k != key);
            out.entries.push((key, action));
        }
        out
    }

    pub fn action(&self, key: char) -> Option<TouchKeyAction> {
        self.entries
            .iter()
            .find(|(k, _)| *k == key)
            .map(|&(_, a)| a)
    }

    #[cfg(test)]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

fn parse_action(text: &str) -> Option<TouchKeyAction> {
    let (name, arg) = text.split_once(':')?;
    match name {
        "select" => {
            let n: usize = arg.parse().ok()?;
            n.checked_sub(1).map(TouchKeyAction::SelectCandidate)
        }
        _ => None,
    }
}

#[cfg(test)]
#[path = "touch_bindings_tests.rs"]
mod tests;
