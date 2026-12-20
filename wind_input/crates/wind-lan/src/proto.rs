//! 协议版本与能力（设计 docs/design/sync-lan-compat.md）。
//!
//! 版本只表达「硬不兼容」：[`PROTO_VERSION`] 是本机说的版本，[`PROTO_MIN`] 是本机还肯接受的最低对端版本。
//! 其余差异一律走能力令牌 [`Caps`]：新功能加令牌，旧版不认识就当没有，不影响已有功能。

use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

use crate::LanError;

/// 本机说的协议版本。
pub const PROTO_VERSION: u16 = 1;
/// 本机还兼容的最低对端版本。
pub const PROTO_MIN: u16 = 1;

/// 基线能力：文字与图片同步。对端没带 caps 时按它算。
pub const CAP_TEXT: &str = "text";
/// 文件互传。
pub const CAP_FILES: &str = "files";

/// 单个令牌与令牌个数的上限；超出的丢弃（不报错）。
const MAX_TOKEN: usize = 32;
const MAX_TOKENS: usize = 32;

/// 能力令牌集合。序列化为字符串数组；不认识的令牌原样保留，不合规的令牌静默丢弃。
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize)]
#[serde(transparent)]
pub struct Caps(BTreeSet<String>);

impl Caps {
    /// 基线能力 `{"text"}`。
    pub fn baseline() -> Self {
        Self::from_tokens([CAP_TEXT])
    }

    /// 本机支持的全部能力。
    pub fn local() -> Self {
        Self::from_tokens([CAP_TEXT, CAP_FILES])
    }

    pub fn from_tokens<I, S>(it: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        Self(
            it.into_iter()
                .map(|s| s.as_ref().to_owned())
                .filter(|s| {
                    !s.is_empty()
                        && s.len() <= MAX_TOKEN
                        && s.bytes().all(|b| b.is_ascii_graphic() && b != b',')
                })
                .take(MAX_TOKENS)
                .collect(),
        )
    }

    pub fn contains(&self, token: &str) -> bool {
        self.0.contains(token)
    }

    pub fn iter(&self) -> impl Iterator<Item = &str> {
        self.0.iter().map(String::as_str)
    }

    /// 逗号分隔（mDNS TXT 的 `cap`）。
    pub fn to_csv(&self) -> String {
        self.0
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>()
            .join(",")
    }

    pub fn from_csv(s: &str) -> Self {
        Self::from_tokens(s.split(','))
    }
}

impl<'de> Deserialize<'de> for Caps {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        Ok(Self::from_tokens(Vec::<String>::deserialize(d)?))
    }
}

/// 握手载荷：本机或对端的自我介绍。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hello {
    pub dev: String,
    pub proto: u16,
    pub min: u16,
    pub caps: Caps,
}

impl Hello {
    /// 本机的介绍：当前版本、全部能力。
    pub fn local(dev: &str) -> Self {
        Self {
            dev: dev.to_owned(),
            proto: PROTO_VERSION,
            min: PROTO_MIN,
            caps: Caps::local(),
        }
    }
}

impl From<&str> for Hello {
    fn from(dev: &str) -> Self {
        Self::local(dev)
    }
}

impl From<&String> for Hello {
    fn from(dev: &String) -> Self {
        Self::local(dev)
    }
}

fn one() -> u16 {
    1
}

/// 线上格式：读端忽略不认识的字段，`proto` / `min` 缺省 1，`caps` 缺省按基线。
#[derive(Serialize, Deserialize)]
struct HelloWire {
    dev: String,
    #[serde(default = "one")]
    proto: u16,
    #[serde(default = "one")]
    min: u16,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    caps: Option<Caps>,
}

impl Hello {
    pub(crate) fn encode(&self) -> Result<Vec<u8>, LanError> {
        serde_json::to_vec(&HelloWire {
            dev: self.dev.clone(),
            proto: self.proto,
            min: self.min,
            caps: Some(self.caps.clone()),
        })
        .map_err(|_| LanError::Frame)
    }

    pub(crate) fn decode(b: &[u8]) -> Result<Self, LanError> {
        let w: HelloWire = serde_json::from_slice(b).map_err(|_| LanError::Frame)?;
        Ok(Self {
            dev: w.dev,
            proto: w.proto,
            min: w.min,
            caps: w.caps.unwrap_or_else(Caps::baseline),
        })
    }

    /// 握手完成后双方用同一规则判断：对方要求更新的版本，或本机不再兼容对方，即硬不兼容。
    pub(crate) fn check_compat(&self, peer: &Hello) -> Result<(), LanError> {
        if peer.min > self.proto || self.min > peer.proto {
            return Err(LanError::Incompatible {
                peer_proto: peer.proto,
                peer_min: peer.min,
            });
        }
        Ok(())
    }
}

#[cfg(test)]
#[path = "proto_tests.rs"]
mod tests;
