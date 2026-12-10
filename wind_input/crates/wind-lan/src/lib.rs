//! 局域网剪贴板通道：帧编解码、Noise PSK 加密传输与配对码（设计 docs/design/sync-clipboard.md §3.1、§5）。
//!
//! 互通圈 = 持有同一把 DEK 的设备；通道以 `lan` 子密钥（[`LanPsk`]）为 PSK 双向认证，
//! 持有别的 DEK 的设备握手即失败，拿不到任何明文。

pub mod deadline;
pub mod discover;
pub mod frame;
pub mod pair;
pub mod transport;

pub use deadline::DeadlineStream;
pub use discover::{
    Announce, BrowseFilter, Discovery, FakeDiscovery, FakeNet, MdnsDiscovery, Peer, PeerEvent,
    ServiceKind, circle_id, group_tag,
};
pub use frame::{
    ClipItem, FileKind, FileOffer, ImageOffer, MAX_FILE, MAX_FILE_NAME, MAX_FRAME, MAX_IMAGE_CHUNK,
    MAX_MIME, MAX_REJECT_REASON, MAX_THUMB, Msg,
};
pub use transport::SecureChannel;
pub use wind_sync::crypto::LanPsk;

/// 局域网通道错误。
#[derive(Debug, thiserror::Error)]
pub enum LanError {
    /// 认证失败：PSK 不同（不同互通圈）或密文被篡改。
    #[error("局域网认证失败")]
    Auth,
    /// 帧格式错误（长度不符、JSON 无法解析、握手载荷非法）。
    #[error("局域网帧格式错误")]
    Frame,
    #[error("局域网 I/O 错误: {0}")]
    Io(#[from] std::io::Error),
    /// 对方正忙（取图时发送名额已满），稍后再试。
    #[error("对方正忙")]
    Busy,
    /// 帧体超过 [`MAX_FRAME`]。
    #[error("局域网帧过大")]
    TooLarge,
}
