//! 同步配置链接（设计 `docs/design/sync-config-link.md` §1）：存储设置 + 存储密码 + 同步密钥打成一条链接。
//!
//! - 明文：`windinput-sync#<base64url(JSON)>`
//! - 加口令：`windinput-sync#e1.<base64url(salt‖nonce‖密文)>`，Argon2id 派生密钥，XChaCha20-Poly1305 加密同一份 JSON。
//!
//! 刻意不做成可点击的 URI（`windinput://` 另有用途）：导入只能由用户主动粘贴。

use argon2::{Algorithm, Argon2, Params, Version};
use base64::Engine as _;
use base64::alphabet::URL_SAFE;
use base64::engine::{DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig};
use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use wind_sync_ipc::Backend;

use crate::crypto::{Dek, random_bytes};

pub const PREFIX: &str = "windinput-sync#";
/// 当前格式版本。
pub const VERSION: u64 = 1;
const ENC_TAG: &str = "e1.";
const SALT_LEN: usize = 16;
const NONCE_LEN: usize = 24;
const TAG_LEN: usize = 16;
/// Argon2id 参数：19 MiB、2 轮、单线程（OWASP 推荐的下限，手机上约百毫秒级）。
const KDF_MEM_KIB: u32 = 19 * 1024;
const KDF_TIME: u32 = 2;
const KDF_LANES: u32 = 1;
const AAD: &[u8] = b"windinput-sync-link-e1";

/// 不补 `=`（解码前已去掉）。
const B64: GeneralPurpose = GeneralPurpose::new(
    &URL_SAFE,
    GeneralPurposeConfig::new()
        .with_encode_padding(false)
        .with_decode_padding_mode(DecodePaddingMode::RequireNone),
);

/// 链接内容。`Debug` 不输出机密。
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinkPayload {
    pub v: u64,
    pub backend: Backend,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub skip_cert_verify: bool,
    /// 存储密码 / S3 secret。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub secret: Option<String>,
    /// 同步密钥（[`Dek::to_key_string`] 的形式）。
    pub key: String,
}

impl std::fmt::Debug for LinkPayload {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LinkPayload")
            .field("v", &self.v)
            .field("backend", &self.backend)
            .field("skip_cert_verify", &self.skip_cert_verify)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum LinkError {
    #[error("链接不完整或已损坏，请重新复制完整的链接")]
    Broken,
    #[error("这条链接设了口令，请输入口令")]
    NeedPassphrase,
    #[error("口令不对")]
    BadPassphrase,
    #[error("链接来自更新版本的清风输入法，请先升级本机")]
    TooNew,
}

/// 空口令视同不设。
fn passphrase_of(p: Option<&str>) -> Option<&str> {
    p.map(str::trim).filter(|p| !p.is_empty())
}

fn derive(passphrase: &str, salt: &[u8]) -> [u8; 32] {
    let params = Params::new(KDF_MEM_KIB, KDF_TIME, KDF_LANES, Some(32)).expect("参数为常量");
    let mut out = [0u8; 32];
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
        .hash_password_into(passphrase.as_bytes(), salt, &mut out)
        .expect("盐长与输出长为常量");
    out
}

/// 生成链接；`passphrase` 为空或 None 时为明文链接。
pub fn encode(p: &LinkPayload, passphrase: Option<&str>) -> String {
    let json = serde_json::to_vec(p).expect("链接内容可序列化");
    let Some(pass) = passphrase_of(passphrase) else {
        return format!("{PREFIX}{}", B64.encode(json));
    };
    let salt = random_bytes::<SALT_LEN>();
    let nonce = random_bytes::<NONCE_LEN>();
    let key = derive(pass, &salt);
    let ct = XChaCha20Poly1305::new((&key).into())
        .encrypt(
            XNonce::from_slice(&nonce),
            Payload {
                msg: &json,
                aad: AAD,
            },
        )
        .expect("加密不会失败");
    let mut raw = Vec::with_capacity(SALT_LEN + NONCE_LEN + ct.len());
    raw.extend_from_slice(&salt);
    raw.extend_from_slice(&nonce);
    raw.extend_from_slice(&ct);
    format!("{PREFIX}{ENC_TAG}{}", B64.encode(raw))
}

/// 去掉空白（含全角空格）与零宽字符：聊天软件常在长串里插这些。
fn compact(s: &str) -> String {
    s.chars()
        .filter(|c| {
            !c.is_whitespace() && !matches!(c, '\u{200b}'..='\u{200d}' | '\u{2060}' | '\u{feff}')
        })
        .collect()
}

/// 取 `#` 之后的负载；前缀大小写不敏感，前面可以有别的文字，末尾粘上的标点去掉。
fn payload_of(link: &str) -> Result<String, LinkError> {
    let s = compact(link);
    let at = s
        .to_ascii_lowercase()
        .find(PREFIX)
        .ok_or(LinkError::Broken)?;
    let body = &s[at + PREFIX.len()..];
    let ok = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '=');
    let body = body.trim_end_matches(|c| !ok(c));
    if body.is_empty() || !body.chars().all(ok) {
        return Err(LinkError::Broken);
    }
    // `=` 只可能是补齐，个数不对也不计较
    Ok(body.replace('=', ""))
}

/// 解析链接。加口令的链接缺口令报 [`LinkError::NeedPassphrase`]；明文链接忽略口令。
pub fn decode(link: &str, passphrase: Option<&str>) -> Result<LinkPayload, LinkError> {
    let body = payload_of(link)?;
    let json = match body.split_once('.') {
        None => B64.decode(&body).map_err(|_| LinkError::Broken)?,
        Some((tag, data)) if format!("{tag}.") == ENC_TAG => {
            let pass = passphrase_of(passphrase).ok_or(LinkError::NeedPassphrase)?;
            decrypt(pass, data)?
        }
        // 更新的加密格式（e2. …）
        Some((tag, _))
            if tag.len() > 1
                && tag.starts_with('e')
                && tag[1..].bytes().all(|b| b.is_ascii_digit()) =>
        {
            return Err(LinkError::TooNew);
        }
        Some(_) => return Err(LinkError::Broken),
    };
    parse_json(&json)
}

fn decrypt(pass: &str, data: &str) -> Result<Vec<u8>, LinkError> {
    let raw = B64.decode(data).map_err(|_| LinkError::Broken)?;
    if raw.len() < SALT_LEN + NONCE_LEN + TAG_LEN {
        return Err(LinkError::Broken);
    }
    let (salt, rest) = raw.split_at(SALT_LEN);
    let (nonce, ct) = rest.split_at(NONCE_LEN);
    let key = derive(pass, salt);
    // 截断的密文同样解不开，与口令不对分不出来
    XChaCha20Poly1305::new((&key).into())
        .decrypt(XNonce::from_slice(nonce), Payload { msg: ct, aad: AAD })
        .map_err(|_| LinkError::BadPassphrase)
}

fn parse_json(json: &[u8]) -> Result<LinkPayload, LinkError> {
    let v: Value = serde_json::from_slice(json).map_err(|_| LinkError::Broken)?;
    match v.get("v").and_then(Value::as_u64) {
        Some(n) if n > VERSION => return Err(LinkError::TooNew),
        Some(VERSION) => {}
        _ => return Err(LinkError::Broken),
    }
    let p: LinkPayload = serde_json::from_value(v).map_err(|_| LinkError::Broken)?;
    if Dek::from_key_string(&p.key).is_err() {
        return Err(LinkError::Broken);
    }
    Ok(p)
}

#[cfg(test)]
#[path = "link_tests.rs"]
mod tests;
