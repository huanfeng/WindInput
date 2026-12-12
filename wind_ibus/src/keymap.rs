//! IBus keysym → WindInput 虚拟键码（Windows VK 命名空间）。
//!
//! IBus 的 keyval 就是 X11 keysym。服务端一律按 Windows VK 处理（VK 常量 SSOT 在
//! `wind-keys/src/keymap.rs`），与 C++ addon 的 `KeyMap.cpp` 同一套语义：
//! 未覆盖的键返回 0，调用方原样交还宿主——绝不要把任意 keysym 直接当 VK 发过去。
//!
//! Shift 过的符号（`!` `@` `{` …）要还原到它所在的物理键（US 布局），
//! 否则服务端会收到一个不存在的 VK。

use librush::ibus::xkeysym::Keysym;
use wind_ipc::protocol::{MOD_LCTRL, MOD_LSHIFT, MOD_RCTRL, MOD_RSHIFT};
use wind_keys::keymap::*;

/// keysym → VK；未覆盖的键返回 0（透传给宿主）。
pub fn keysym_to_vk(keyval: Keysym) -> u32 {
    use Keysym as K;
    match keyval {
        K::Escape => VK_ESCAPE,
        K::BackSpace => VK_BACK,
        K::Tab | K::ISO_Left_Tab => VK_TAB,
        K::Return | K::KP_Enter => VK_RETURN,
        K::space => VK_SPACE,
        K::Delete | K::KP_Delete => VK_DELETE,
        K::Prior | K::KP_Prior => VK_PRIOR,
        K::Next | K::KP_Next => VK_NEXT,
        K::End | K::KP_End => VK_END,
        K::Home | K::KP_Home => VK_HOME,
        K::Left | K::KP_Left => VK_LEFT,
        K::Up | K::KP_Up => VK_UP,
        K::Right | K::KP_Right => VK_RIGHT,
        K::Down | K::KP_Down => VK_DOWN,
        // 修饰键必须发左右专用 VK：服务端的 toggle 键（`toggle_mode_keys = ["lshift","rshift"]`）
        // 与二三候选的 `lrshift`/`lrctrl` 都按 VK_LSHIFT…VK_RCONTROL 匹配，发笼统的 0x10..0x12
        // 会全部落空（表现为 Shift 切不了中英文）。
        K::Shift_L => VK_LSHIFT,
        K::Shift_R => VK_RSHIFT,
        K::Control_L => VK_LCONTROL,
        K::Control_R => VK_RCONTROL,
        K::Alt_L => VK_LMENU,
        K::Alt_R => VK_RMENU,
        K::Caps_Lock => VK_CAPITAL,
        K::Num_Lock => VK_NUMLOCK,
        K::Scroll_Lock => VK_SCROLL,
        K::Super_L => VK_LWIN,
        K::Super_R => VK_RWIN,
        K::F1 => VK_F1,
        K::F2 => VK_F2,
        K::F3 => VK_F3,
        K::F4 => VK_F4,
        K::F5 => VK_F5,
        K::F6 => VK_F6,
        K::F7 => VK_F7,
        K::F8 => VK_F8,
        K::F9 => VK_F9,
        K::F10 => VK_F10,
        K::F11 => VK_F11,
        K::F12 => VK_F12,
        // OEM 键
        K::grave => VK_BACKTICK,
        K::minus => VK_MINUS,
        K::equal => VK_EQUAL,
        K::bracketleft => VK_LBRACKET,
        K::bracketright => VK_RBRACKET,
        K::backslash => VK_BACKSLASH,
        K::semicolon => VK_SEMICOLON,
        K::apostrophe => VK_QUOTE,
        K::comma => VK_COMMA,
        K::period => VK_PERIOD,
        K::slash => VK_SLASH,
        // Shift 后的符号还原到物理键（US 布局），与 C++ KeyMap.cpp 的反查表同义。
        K::exclam => VK_1,
        K::at => VK_2,
        K::numbersign => VK_3,
        K::dollar => VK_4,
        K::percent => VK_5,
        K::asciicircum => VK_6,
        K::ampersand => VK_7,
        K::asterisk => VK_8,
        K::parenleft => VK_9,
        K::parenright => VK_0,
        K::underscore => VK_MINUS,
        K::plus => VK_EQUAL,
        K::braceleft => VK_LBRACKET,
        K::braceright => VK_RBRACKET,
        K::bar => VK_BACKSLASH,
        K::colon => VK_SEMICOLON,
        K::quotedbl => VK_QUOTE,
        K::less => VK_COMMA,
        K::greater => VK_PERIOD,
        K::question => VK_SLASH,
        K::asciitilde => VK_BACKTICK,
        // 小键盘
        K::KP_0 => VK_NUMPAD0,
        K::KP_1 => VK_NUMPAD1,
        K::KP_2 => VK_NUMPAD2,
        K::KP_3 => VK_NUMPAD3,
        K::KP_4 => VK_NUMPAD4,
        K::KP_5 => VK_NUMPAD5,
        K::KP_6 => VK_NUMPAD6,
        K::KP_7 => VK_NUMPAD7,
        K::KP_8 => VK_NUMPAD8,
        K::KP_9 => VK_NUMPAD9,
        K::KP_Multiply => VK_MULTIPLY,
        K::KP_Add => VK_ADD,
        K::KP_Subtract => VK_SUBTRACT,
        K::KP_Decimal => VK_DECIMAL,
        K::KP_Divide => VK_DIVIDE,
        other => ascii_vk(other),
    }
}

/// ASCII 字母/数字直接就是 VK 值（字母统一到大写）。
fn ascii_vk(keyval: Keysym) -> u32 {
    let k: u32 = keyval.into();
    if (u32::from(b'a')..=u32::from(b'z')).contains(&k) {
        return VK_A + (k - u32::from(b'a'));
    }
    if (VK_0..=VK_9).contains(&k) || (VK_A..=VK_Z).contains(&k) {
        k
    } else {
        0
    }
}

/// 左右专用修饰位：按按下的具体 keysym 补 `MOD_LSHIFT` / `MOD_RSHIFT` / `MOD_LCTRL` / `MOD_RCTRL`。
///
/// 服务端的候选与热键只看通用位；左右位是给「轻敲切换」那类判定用的。
pub fn modifier_side(keyval: Keysym) -> Option<u32> {
    use Keysym as K;
    match keyval {
        K::Shift_L => Some(MOD_LSHIFT),
        K::Shift_R => Some(MOD_RSHIFT),
        K::Control_L => Some(MOD_LCTRL),
        K::Control_R => Some(MOD_RCTRL),
        _ => None,
    }
}

#[cfg(test)]
#[path = "keymap_tests.rs"]
mod tests;
