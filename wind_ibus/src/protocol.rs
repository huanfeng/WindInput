//! 发往核心的上行 payload 构造（KEY_EVENT / FOCUS / IME_ACTIVATED / 候选操作等）。
//!
//! 下行解析（服务端回包）见 `response.rs`。这里只管「构造字节」，
//! 真正的 IO 由 `service_client.rs` 完成。所有布局以 `wind-ipc` 的结构体为准
//! （`KeyPayload` / `FocusGainedPayload` / `FocusLostPayload`）。

use wind_ipc::protocol::{KeyPayload, MOD_ALT, MOD_CTRL, MOD_SHIFT, MOD_WIN};

/// 按实例 id 生成客户端身份。
///
/// IBus 不暴露稳定的宿主进程号；`focus_in_id` 只提供客户端类型与部分应用名。
/// 这里高 32 位放字面量标记、低 32 位放实例 id，让服务端区分不同引擎实例。
pub fn client_token(id: u32) -> u64 {
    (0x4942_5553_u64) << 32 | u64::from(id)
}

/// `CMD_FOCUS_LOST` 的 reason：焦点切走（与 C++ addon 的 `FOCUS_LOST_REASON_THREAD` 同值域）。
pub const FOCUS_LOST_REASON_THREAD: u8 = 1;

/// 把按键按 `KeyPayload` 格式编码成 20 字节 payload，随 `CMD_KEY_EVENT` 发给 core。
///
/// IBus 前端不实现任何方案逻辑——全部下沉到 coordinator，这里只把 key_code +
/// modifiers + event_type + 锁定态塞对。
pub fn encode_key_event_payload(
    vk: u32,
    modifiers: u32,
    toggles: u8,
    pressed: bool,
    prev_char: u16,
) -> Vec<u8> {
    KeyPayload {
        key_code: vk,
        scan_code: 0,
        modifiers,
        event_type: u8::from(!pressed),
        toggles,
        event_seq: 0,
        prev_char,
        // 本端没有输入序列记账：0 让核心使用自己的记录；UNKNOWN 反而会禁止回退。
        seq_char: 0,
    }
    .to_bytes()
    .to_vec()
}

/// IBus 修饰状态 → 协议通用修饰位（Shift / Ctrl / Alt / Win）。
///
/// 只报通用位：服务端热键哈希按通用位算；左右专用位（`MOD_LSHIFT`…）由
/// `keymap::modifier_side` 按按下的具体 keysym 单独补。
pub fn base_modifiers(shift: bool, control: bool, alt: bool, win: bool) -> u32 {
    let mut m = 0;
    if shift {
        m |= MOD_SHIFT;
    }
    if control {
        m |= MOD_CTRL;
    }
    if alt {
        m |= MOD_ALT;
    }
    if win {
        m |= MOD_WIN;
    }
    m
}

/// `CMD_IME_ACTIVATED` / `CMD_IME_DEACTIVATED` 的载荷：整个载荷就是一个客户端 token。
pub fn encode_client_token(token: u64) -> Vec<u8> {
    token.to_le_bytes().to_vec()
}

/// `CMD_FOCUS_LOST` 载荷：`clientToken u64 + reason u8`（9 字节）。
pub fn encode_focus_lost(token: u64, reason: u8) -> Vec<u8> {
    let mut out = Vec::with_capacity(9);
    out.extend_from_slice(&token.to_le_bytes());
    out.push(reason);
    out
}

/// `CMD_FOCUS_GAINED` 载荷：`CaretPayload(20)` + `clientToken u64` + `inputScopeMask u64`
/// + `disabled u8` + `reason u8` + `caretSource u8`（共 39 字节）+ 变长段 `app`、`windowClass`。
///
/// caret 段全 0（高度 0 → 服务端忽略）；变长段是 `u32 长度 + UTF-8`，不是 NUL 分隔。
/// 第一段在协议里叫 bundleId（macOS 专用），Linux 侧放宿主程序名；
/// 拿不到身份的 IBus 客户端类型发空串，不伪造应用名。
pub fn encode_focus_gained(
    token: u64,
    app: &str,
    window_class: &str,
    input_scope_mask: u64,
) -> Vec<u8> {
    let mut out = Vec::with_capacity(39 + app.len() + window_class.len() + 8);
    out.extend_from_slice(&[0u8; 20]); // caret：全 0 = 不提供
    out.extend_from_slice(&token.to_le_bytes());
    out.extend_from_slice(&input_scope_mask.to_le_bytes());
    out.push(0); // disabled
    out.push(0); // reason
    out.push(0); // caretSource = UNKNOWN（1 字节，与 wind-ipc 的 FocusGainedPayload::SIZE 对齐）
    push_len_str(&mut out, app);
    push_len_str(&mut out, window_class);
    out
}

/// `CMD_CARET_UPDATE` 载荷：`x u32 + y u32 + height u32`（屏幕坐标，与 C++ addon 同域）。
pub fn encode_caret_update(x: i32, y: i32, height: i32) -> Vec<u8> {
    let mut out = Vec::with_capacity(12);
    out.extend_from_slice(&(x as u32).to_le_bytes());
    out.extend_from_slice(&(y as u32).to_le_bytes());
    out.extend_from_slice(&(height as u32).to_le_bytes());
    out
}

/// `CMD_CANDIDATE_SELECT` 载荷：页内下标 i32；`-1` 上页 / `-2` 下页。
pub fn encode_candidate_select(page_index: i32) -> Vec<u8> {
    page_index.to_le_bytes().to_vec()
}

/// `CMD_CANDIDATE_SCROLL` 载荷：滚轮增量 i32，正 = 上滚。
pub fn encode_candidate_scroll(delta: i32) -> Vec<u8> {
    delta.to_le_bytes().to_vec()
}

fn push_len_str(out: &mut Vec<u8>, s: &str) {
    out.extend_from_slice(&(s.len() as u32).to_le_bytes());
    out.extend_from_slice(s.as_bytes());
}

#[cfg(test)]
#[path = "protocol_tests.rs"]
mod tests;
