//! 消息类型与长度前缀帧。
//!
//! 帧 = `u32 BE 帧体长度` + 帧体；帧体 = `u32 BE JSON 长度` + JSON + 附件字节。
//! 二进制字段（缩略图、图片原图的分块）不进 JSON，作为附件原样跟在后面：编成 JSON 数组或
//! base64 会胀好几倍。原图按 [`MAX_IMAGE_CHUNK`] 分块传，图片大小不受帧体上限约束。

use std::io::Read;

use serde::{Deserialize, Serialize};

use crate::LanError;

/// 帧体上限（12 MiB）：协议的安全界限，收方据此在分配前拒收超长帧。
pub const MAX_FRAME: usize = 12 * 1024 * 1024;

/// 图片原图一块的上限（4 MiB）。
pub const MAX_IMAGE_CHUNK: usize = 4 * 1024 * 1024;

/// 缩略图上限（16 KiB）。
pub const MAX_THUMB: usize = 16 * 1024;

/// 单个文件上限（2 GiB）。
pub const MAX_FILE: u64 = 2 << 30;

/// 文件名上限（字节）。
pub const MAX_FILE_NAME: usize = 255;

/// mime 字符串上限（字节）。
pub const MAX_MIME: usize = 100;

/// 拒绝原因上限（字节）。
pub const MAX_REJECT_REASON: usize = 128;

/// 一条剪贴板文本。`Debug` 只打 id、来源与长度，绝不打正文。
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClipItem {
    pub id: String,
    pub from: String,
    pub ts: u64,
    pub text: String,
}

/// 图片预告：只带缩略图（≤ [`MAX_THUMB`]），原图由接收方点选时用 [`Msg::ImageGet`] 拉取。
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImageOffer {
    pub id: String,
    pub from: String,
    pub ts: u64,
    pub size: u32,
    pub thumb_png: Vec<u8>,
    /// 「发送到」只发给这一台：接收方收到即在后台取原图，发送方不必一直等着被取。
    pub direct: bool,
}

/// 互传内容的类别。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FileKind {
    File,
    Image,
    Text,
}

/// 文件预告：缩略图（≤ [`MAX_THUMB`]，可空）走附件；正文由接收方用 [`Msg::ImageGet`] 按 id 拉取。
/// 文件名与 mime 不可信，接收方须清洗后再用。
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileOffer {
    pub id: String,
    pub from: String,
    pub ts: u64,
    pub name: String,
    pub size: u64,
    pub mime: String,
    pub kind: FileKind,
    pub thumb_png: Vec<u8>,
}

/// 局域网通道上的消息。`Debug` 不打正文与二进制内容。
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Msg {
    Clip(ClipItem),
    ImageOffer(ImageOffer),
    FileOffer(FileOffer),
    ImageGet {
        id: String,
    },
    /// 原图的一块：`offset` 是本块在整张里的起点，`total` 是整张的字节数（每块都带、须一致）。
    /// 解码时已保证本块非空、≤ [`MAX_IMAGE_CHUNK`]、`offset + len ≤ total`。
    ImageChunk {
        id: String,
        offset: u64,
        total: u64,
        bytes: Vec<u8>,
    },
    Ack {
        id: String,
    },
    /// 取图请求被拒：对方同时在发的原图已满（稍后再试）。不带附件。
    Busy {
        id: String,
    },
    /// 接收方拒绝（或取消）一次文件传输；`reason` ≤ [`MAX_REJECT_REASON`] 字节。不带附件。
    Reject {
        id: String,
        reason: String,
    },
    Ping,
}

impl std::fmt::Debug for ClipItem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ClipItem")
            .field("id", &self.id)
            .field("from", &self.from)
            .field("text_len", &self.text.len())
            .finish_non_exhaustive()
    }
}

impl std::fmt::Debug for ImageOffer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ImageOffer")
            .field("id", &self.id)
            .field("from", &self.from)
            .field("size", &self.size)
            .field("thumb_len", &self.thumb_png.len())
            .field("direct", &self.direct)
            .finish_non_exhaustive()
    }
}

impl std::fmt::Debug for FileOffer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FileOffer")
            .field("id", &self.id)
            .field("from", &self.from)
            .field("size", &self.size)
            .field("kind", &self.kind)
            .finish_non_exhaustive()
    }
}

impl std::fmt::Debug for Msg {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Msg::Clip(c) => f.debug_tuple("Clip").field(c).finish(),
            Msg::ImageOffer(o) => f.debug_tuple("ImageOffer").field(o).finish(),
            Msg::FileOffer(o) => f.debug_tuple("FileOffer").field(o).finish(),
            Msg::ImageGet { id } => f.debug_struct("ImageGet").field("id", id).finish(),
            Msg::ImageChunk {
                id,
                offset,
                total,
                bytes,
            } => f
                .debug_struct("ImageChunk")
                .field("id", id)
                .field("offset", offset)
                .field("total", total)
                .field("len", &bytes.len())
                .finish(),
            Msg::Ack { id } => f.debug_struct("Ack").field("id", id).finish(),
            Msg::Busy { id } => f.debug_struct("Busy").field("id", id).finish(),
            Msg::Reject { id, reason } => f
                .debug_struct("Reject")
                .field("id", id)
                .field("reason_len", &reason.len())
                .finish(),
            Msg::Ping => f.write_str("Ping"),
        }
    }
}

/// 线上 JSON 部分：与 [`Msg`] 一一对应，二进制字段挪到附件。
#[derive(Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
enum Wire {
    Clip(ClipItem),
    ImageOffer {
        id: String,
        from: String,
        ts: u64,
        size: u32,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        direct: bool,
    },
    FileOffer {
        id: String,
        from: String,
        ts: u64,
        name: String,
        size: u64,
        mime: String,
        kind: FileKind,
    },
    ImageGet {
        id: String,
    },
    ImageChunk {
        id: String,
        offset: u64,
        total: u64,
    },
    Ack {
        id: String,
    },
    /// 取图请求被拒：对方同时在发的原图已满（稍后再试）。不带附件。
    Busy {
        id: String,
    },
    Reject {
        id: String,
        reason: String,
    },
    Ping,
}

fn split(m: &Msg) -> (Wire, &[u8]) {
    match m {
        Msg::Clip(c) => (Wire::Clip(c.clone()), &[]),
        Msg::ImageOffer(o) => (
            Wire::ImageOffer {
                id: o.id.clone(),
                from: o.from.clone(),
                ts: o.ts,
                size: o.size,
                direct: o.direct,
            },
            &o.thumb_png,
        ),
        Msg::FileOffer(o) => (
            Wire::FileOffer {
                id: o.id.clone(),
                from: o.from.clone(),
                ts: o.ts,
                name: o.name.clone(),
                size: o.size,
                mime: o.mime.clone(),
                kind: o.kind,
            },
            &o.thumb_png,
        ),
        Msg::ImageGet { id } => (Wire::ImageGet { id: id.clone() }, &[]),
        Msg::ImageChunk {
            id,
            offset,
            total,
            bytes,
        } => (
            Wire::ImageChunk {
                id: id.clone(),
                offset: *offset,
                total: *total,
            },
            bytes,
        ),
        Msg::Ack { id } => (Wire::Ack { id: id.clone() }, &[]),
        Msg::Busy { id } => (Wire::Busy { id: id.clone() }, &[]),
        Msg::Reject { id, reason } => (
            Wire::Reject {
                id: id.clone(),
                reason: reason.clone(),
            },
            &[],
        ),
        Msg::Ping => (Wire::Ping, &[]),
    }
}

fn join(w: Wire, att: &[u8]) -> Result<Msg, LanError> {
    let no_att = |m: Msg| {
        if att.is_empty() {
            Ok(m)
        } else {
            Err(LanError::Frame)
        }
    };
    match w {
        Wire::Clip(c) => no_att(Msg::Clip(c)),
        Wire::ImageOffer { .. } if att.len() > MAX_THUMB => Err(LanError::Frame),
        Wire::ImageOffer {
            id,
            from,
            ts,
            size,
            direct,
        } => Ok(Msg::ImageOffer(ImageOffer {
            id,
            from,
            ts,
            size,
            thumb_png: att.to_vec(),
            direct,
        })),
        Wire::FileOffer {
            name, size, mime, ..
        } if att.len() > MAX_THUMB
            || name.len() > MAX_FILE_NAME
            || mime.len() > MAX_MIME
            || size == 0
            || size > MAX_FILE =>
        {
            Err(LanError::Frame)
        }
        Wire::FileOffer {
            id,
            from,
            ts,
            name,
            size,
            mime,
            kind,
        } => Ok(Msg::FileOffer(FileOffer {
            id,
            from,
            ts,
            name,
            size,
            mime,
            kind,
            thumb_png: att.to_vec(),
        })),
        Wire::ImageGet { id } => no_att(Msg::ImageGet { id }),
        Wire::ImageChunk { id, offset, total } => {
            let fits = offset
                .checked_add(att.len() as u64)
                .is_some_and(|end| end <= total);
            if att.is_empty() || att.len() > MAX_IMAGE_CHUNK || !fits {
                return Err(LanError::Frame);
            }
            Ok(Msg::ImageChunk {
                id,
                offset,
                total,
                bytes: att.to_vec(),
            })
        }
        Wire::Ack { id } => no_att(Msg::Ack { id }),
        Wire::Busy { id } => no_att(Msg::Busy { id }),
        Wire::Reject { reason, .. } if reason.len() > MAX_REJECT_REASON => Err(LanError::Frame),
        Wire::Reject { id, reason } => no_att(Msg::Reject { id, reason }),
        Wire::Ping => no_att(Msg::Ping),
    }
}

/// 编码成完整的一帧（含 4 字节长度头）；帧体超过 [`MAX_FRAME`] 返回 `TooLarge`。
pub fn encode(m: &Msg) -> Result<Vec<u8>, LanError> {
    let (wire, att) = split(m);
    if att.len() > MAX_FRAME {
        return Err(LanError::TooLarge);
    }
    let json = serde_json::to_vec(&wire).map_err(|_| LanError::Frame)?;
    let body = 4 + json.len() + att.len();
    if body > MAX_FRAME {
        return Err(LanError::TooLarge);
    }
    let mut out = Vec::with_capacity(4 + body);
    out.extend_from_slice(&(body as u32).to_be_bytes());
    out.extend_from_slice(&(json.len() as u32).to_be_bytes());
    out.extend_from_slice(&json);
    out.extend_from_slice(att);
    Ok(out)
}

/// 校验长度头，返回帧体长度；超限返回 `TooLarge`（调用方据此在分配前拒收）。
pub fn body_len(header: [u8; 4]) -> Result<usize, LanError> {
    let n = u32::from_be_bytes(header) as usize;
    if n > MAX_FRAME {
        return Err(LanError::TooLarge);
    }
    Ok(n)
}

/// 解析帧体（不含 4 字节长度头）。
pub fn decode_body(body: &[u8]) -> Result<Msg, LanError> {
    let (head, rest) = body.split_first_chunk::<4>().ok_or(LanError::Frame)?;
    let json_len = u32::from_be_bytes(*head) as usize;
    if json_len > rest.len() {
        return Err(LanError::Frame);
    }
    let (json, att) = rest.split_at(json_len);
    let wire: Wire = serde_json::from_slice(json).map_err(|_| LanError::Frame)?;
    join(wire, att)
}

/// 从明文流读一帧：先校验长度，超限时不读帧体、不分配。
pub fn read_frame<R: Read>(r: &mut R) -> Result<Msg, LanError> {
    let mut header = [0u8; 4];
    r.read_exact(&mut header)?;
    let n = body_len(header)?;
    let mut body = vec![0u8; n];
    r.read_exact(&mut body)?;
    decode_body(&body)
}

#[cfg(test)]
#[path = "frame_tests.rs"]
mod tests;
