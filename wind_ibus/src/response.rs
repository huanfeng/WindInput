//! 把核心的回包字节解析成引擎可直接消费的结果类型。
//!
//! 服务端对 `CMD_KEY_EVENT` 的应答是 `KeyAction` 族命令（`CMD_PASS_THROUGH` /
//! `CMD_COMMIT_TEXT` / `CMD_UPDATE_COMPOSITION` …），**不是**候选页；候选页只在
//! `CMD_UIELEMENT_QUERY` 的应答（`CMD_UIELEMENT_PAGE`）里出现。新增下行命令必须在
//! [`dispatch`] 里显式接一臂：漏接会被当成 `Unknown` 而按键被吞。

use wind_ipc::codec::{decode_header, decode_uielement_page, decode_uielement_page_with_comments};
use wind_ipc::protocol::*;

/// 一个「解析完的回包」。engine 主循环 match 这个 enum。
#[derive(Debug)]
pub enum Response {
    /// 这一键交还宿主（IBus 侧返回 false，宿主继续处理）。
    PassThrough,
    /// 按键已被消费，但没有任何要显示的东西。
    Consumed,
    /// 上屏文本；`new_composition` 非空表示上屏后立刻开始新一轮组合。
    CommitText {
        text: String,
        new_composition: Option<String>,
        flags: u32,
    },
    /// 上屏并把光标回退 `cursor_offset` 个字符（自动配对）。
    CommitTextWithCursor { text: String, cursor_offset: u32 },
    /// 组合串（预编辑）更新；`caret_pos` 是 UTF-8 字节偏移。
    UpdateComposition { text: String, caret_pos: u32 },
    /// 清除组合串。
    ClearComposition,
    /// 先清组合，再把按键交还宿主（联想态回车/退格）。
    ClearThenPassThrough,
    /// 移动宿主光标（智能跳过右括号）。
    MoveCursor { count: u32 },
    /// 删除一对括号（当前服务端未产出）。
    DeletePair,
    /// 删除光标前 `count` 个字符后插入 `text`（智能符号替换）。
    ReplaceBackward { count: u32, text: String },
    /// 待定符号：先按组合显示 `text`，超时后由服务端转为提交。
    HoldComposition { timeout_ms: u32, text: String },
    /// 先提交候选、再显示待定符号。
    CommitAndHold {
        timeout_ms: u32,
        commit_text: String,
        hold_text: String,
    },
    /// 先提交，剩余编码延迟到触发键抬起后再开组合（IBus 无 keyup 屏障，按立即开组合处理）。
    CommitThenDefer {
        timeout_ms: u32,
        commit_text: String,
        deferred: String,
    },
    /// 命令直通车：整段文本直接上屏。
    KeyType { text: String },
    /// 候选快照（`CMD_UIELEMENT_QUERY` / `CMD_UIELEMENT_QUERY_COMMENTS` 的应答）。
    /// `comments` 与 `page.items` 一一对应；走无注释命令时为空。
    CandidatePage {
        page: UiElementPage,
        comments: Vec<String>,
    },
    /// 模式状态推送（仅 push 通道）：中英 / 全半角 / 中文标点。
    ModePush {
        chinese_mode: bool,
        full_width: bool,
        chinese_punct: bool,
    },
    /// 状态帧（STATUS_UPDATE / STATE_PUSH / ACTIVATION_STATUS_PUSH）：只取中英位更新顶栏图标。
    ModeStatus { chinese_mode: bool },
    /// 推送通道上的服务就绪帧：前端无需动作。
    Ignored,
    /// 不认识的命令（版本不同或扩展）——安静忽略，日志留一条。
    Unknown { command: u16 },
    /// 解析过程出错——记 warn，让引擎继续处理下一个事件。
    Error { message: String },
}

impl Response {
    /// 这一响应是否算「吃掉按键」。解析失败按不吃处理：宁可透传，也不要静默吞键。
    pub fn consumes_key(&self) -> bool {
        !matches!(
            self,
            Response::PassThrough
                | Response::ClearThenPassThrough
                | Response::Error { .. }
                | Response::Unknown { .. }
                | Response::Ignored
        )
    }
}

/// 从一个完整帧（`IpcHeader::SIZE + payload`）解析 Response。
pub fn parse_frame(frame: &[u8]) -> Response {
    let Some(header_bytes) = frame.get(..IpcHeader::SIZE) else {
        return Response::Error {
            message: "frame too short".into(),
        };
    };
    let header = match decode_header(header_bytes) {
        Ok(h) => h,
        Err(e) => {
            return Response::Error {
                message: format!("decode header: {e}"),
            };
        }
    };
    dispatch(header.command, &frame[IpcHeader::SIZE..])
}

fn dispatch(command: u16, payload: &[u8]) -> Response {
    match command {
        CMD_PASS_THROUGH => Response::PassThrough,
        CMD_ACK | CMD_CONSUMED => Response::Consumed,
        CMD_CLEAR_THEN_PASS_THROUGH => {
            // Windows 版要靠 SendInput 重放按键，IBus 只要返回 false 宿主就会自己处理。
            Response::ClearThenPassThrough
        }

        CMD_COMMIT_TEXT => match decode_commit_text(payload, 0) {
            Some((flags, text, comp)) => Response::CommitText {
                text,
                new_composition: comp,
                flags,
            },
            None => Response::Error {
                message: "CommitText 载荷残缺".into(),
            },
        },
        // barrier 版多一个 2 字节 barrierSeq，其余布局相同。
        CMD_COMMIT_RESULT => match decode_commit_text(payload, 4) {
            Some((flags, text, comp)) => Response::CommitText {
                text,
                new_composition: comp,
                flags,
            },
            None => Response::Error {
                message: "CommitResult 载荷残缺".into(),
            },
        },
        CMD_UPDATE_COMPOSITION => match payload.get(..4) {
            Some(b) => Response::UpdateComposition {
                caret_pos: u32::from_le_bytes(b.try_into().unwrap()),
                text: utf8(&payload[4..]),
            },
            None => Response::Error {
                message: "UpdateComposition 载荷残缺".into(),
            },
        },
        CMD_CLEAR_COMPOSITION => Response::ClearComposition,
        CMD_COMMIT_TEXT_WITH_CURSOR => match (read_u32(payload, 0), read_u32(payload, 4)) {
            (Some(len), Some(offset)) => match payload.get(8..8 + len as usize) {
                Some(text) => Response::CommitTextWithCursor {
                    text: utf8(text),
                    cursor_offset: offset,
                },
                None => Response::Error {
                    message: "CommitTextWithCursor 文本段残缺".into(),
                },
            },
            _ => Response::Error {
                message: "CommitTextWithCursor 头部残缺".into(),
            },
        },
        CMD_MOVE_CURSOR => Response::MoveCursor {
            count: read_u32(payload, 0).unwrap_or(1),
        },
        CMD_DELETE_PAIR => Response::DeletePair,
        CMD_REPLACE_BACKWARD => match (read_u32(payload, 0), read_u32(payload, 4)) {
            (Some(count), Some(len)) => match payload.get(8..8 + len as usize) {
                Some(text) => Response::ReplaceBackward {
                    count,
                    text: utf8(text),
                },
                None => Response::Error {
                    message: "ReplaceBackward 文本段残缺".into(),
                },
            },
            _ => Response::Error {
                message: "ReplaceBackward 头部残缺".into(),
            },
        },
        CMD_HOLD_COMPOSITION => match (read_u32(payload, 0), read_u32(payload, 4)) {
            (Some(timeout_ms), Some(len)) => match payload.get(8..8 + len as usize) {
                Some(text) => Response::HoldComposition {
                    timeout_ms,
                    text: utf8(text),
                },
                None => Response::Error {
                    message: "HoldComposition 文本段残缺".into(),
                },
            },
            _ => Response::Error {
                message: "HoldComposition 头部残缺".into(),
            },
        },
        CMD_COMMIT_AND_HOLD | CMD_COMMIT_THEN_DEFER => {
            match (
                read_u32(payload, 0),
                read_u32(payload, 4),
                read_u32(payload, 8),
            ) {
                (Some(timeout_ms), Some(first_len), Some(second_len)) => {
                    let first_start = 12;
                    let second_start = first_start + first_len as usize;
                    match (
                        payload.get(first_start..second_start),
                        payload.get(second_start..second_start + second_len as usize),
                    ) {
                        (Some(a), Some(b)) => {
                            let (a, b) = (utf8(a), utf8(b));
                            if command == CMD_COMMIT_AND_HOLD {
                                Response::CommitAndHold {
                                    timeout_ms,
                                    commit_text: a,
                                    hold_text: b,
                                }
                            } else {
                                Response::CommitThenDefer {
                                    timeout_ms,
                                    commit_text: a,
                                    deferred: b,
                                }
                            }
                        }
                        _ => Response::Error {
                            message: "CommitAndHold 文本段残缺".into(),
                        },
                    }
                }
                _ => Response::Error {
                    message: "CommitAndHold 头部残缺".into(),
                },
            }
        }
        CMD_KEY_TYPE => Response::KeyType {
            text: utf8(payload),
        },
        CMD_UIELEMENT_PAGE => match decode_uielement_page(payload) {
            Ok(page) => Response::CandidatePage {
                page,
                comments: Vec::new(),
            },
            Err(e) => Response::Error {
                message: format!("decode UiElementPage: {e}"),
            },
        },
        CMD_UIELEMENT_PAGE_COMMENTS => match decode_uielement_page_with_comments(payload) {
            Ok((page, comments)) => Response::CandidatePage { page, comments },
            Err(e) => Response::Error {
                message: format!("decode UiElementPageWithComments: {e}"),
            },
        },
        CMD_MODE_PUSH => {
            let flags = read_u32(payload, 0).unwrap_or(0);
            Response::ModePush {
                chinese_mode: flags & STATUS_CHINESE_MODE != 0,
                full_width: flags & STATUS_FULL_WIDTH != 0,
                chinese_punct: flags & STATUS_CHINESE_PUNCT != 0,
            }
        }
        CMD_STATUS_UPDATE | CMD_STATE_PUSH | CMD_ACTIVATION_STATUS_PUSH => Response::ModeStatus {
            chinese_mode: read_u32(payload, 0).unwrap_or(0) & STATUS_CHINESE_MODE != 0,
        },
        CMD_SERVICE_READY => Response::Ignored,
        other => Response::Unknown { command: other },
    }
}

/// `CommitText` / `CommitResult` 共用布局：`flags u32`（CommitResult 前面另有 2 字节 barrier
/// + 2 字节 flags）+ `textLen u32` + `compLen u32` + 文本 + 可选组合。
fn decode_commit_text(
    payload: &[u8],
    flags_offset: usize,
) -> Option<(u32, String, Option<String>)> {
    let flags = read_u32(payload, flags_offset)?;
    let text_len = read_u32(payload, flags_offset + 4)? as usize;
    let comp_len = read_u32(payload, flags_offset + 8)? as usize;
    let text_start = flags_offset + 12;
    let text = payload.get(text_start..text_start + text_len)?;
    let comp_end = text_start + text_len + comp_len;
    let comp = payload.get(text_start + text_len..comp_end)?;
    let comp = if comp_len == 0 {
        None
    } else {
        Some(utf8(comp))
    };
    Some((flags, utf8(text), comp))
}

fn read_u32(buf: &[u8], off: usize) -> Option<u32> {
    buf.get(off..off + 4)
        .map(|b| u32::from_le_bytes(b.try_into().unwrap()))
}

fn utf8(b: &[u8]) -> String {
    String::from_utf8_lossy(b).into_owned()
}

#[cfg(test)]
#[path = "response_tests.rs"]
mod tests;
