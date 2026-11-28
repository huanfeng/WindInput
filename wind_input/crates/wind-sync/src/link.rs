//! 同步配置文本（设计 `docs/design/sync-config-link.md` §1）：存储设置 + 存储密码 + 同步密钥打成一段文本。
//!
//! - 明文：`windinput-sync#<base64url(校验‖JSON)>`
//! - 加口令：`windinput-sync#e1.<base64url(校验‖salt‖nonce‖密文)>`，Argon2id 派生密钥，XChaCha20-Poly1305 加密同一份 JSON。
//!
//! 校验是其后字节的 SHA-256 前 4 字节：截断、改坏先报不完整，校验通过而解不开才是口令不对。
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
use sha2::{Digest, Sha256};
use wind_sync_ipc::Backend;

use crate::crypto::{Dek, random_bytes};

pub const PREFIX: &str = "windinput-sync#";
/// 当前格式版本。
pub const VERSION: u64 = 1;
const ENC_TAG: &str = "e1.";
const SALT_LEN: usize = 16;
const NONCE_LEN: usize = 24;
const TAG_LEN: usize = 16;
const CHECK_LEN: usize = 4;
/// Argon2id 参数：64 MiB、3 轮、单线程（手机上一次几百毫秒）。刻意是常量、不写进文本头：
/// 构造的文本不能放大解析方的计算量。要升级就换 `e2.`。
const KDF_MEM_KIB: u32 = 64 * 1024;
const KDF_TIME: u32 = 3;
const KDF_LANES: u32 = 1;
const AAD: &[u8] = b"windinput-sync-link-e1";
/// 导出时口令的最短字符数（短数字口令几乎挡不住穷举）。
pub const MIN_PASSPHRASE_CHARS: usize = 8;

/// 不补 `=`（解码前已去掉）。
const B64: GeneralPurpose = GeneralPurpose::new(
    &URL_SAFE,
    GeneralPurposeConfig::new()
        .with_encode_padding(false)
        .with_decode_padding_mode(DecodePaddingMode::RequireNone),
);

/// 配置文本内容。`Debug` 不输出机密。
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
    #[error("{}", wind_sync_ipc::LINK_ERR_BROKEN)]
    Broken,
    #[error("{}", wind_sync_ipc::LINK_ERR_NEED_PASSPHRASE)]
    NeedPassphrase,
    #[error("{}", wind_sync_ipc::LINK_ERR_BAD_PASSPHRASE)]
    BadPassphrase,
    #[error("{}", wind_sync_ipc::LINK_ERR_TOO_NEW)]
    TooNew,
}

impl LinkError {
    /// 给界面分支用的稳定错误码（文案可能调整，码不变）。
    pub fn code(self) -> &'static str {
        match self {
            LinkError::Broken => "broken",
            LinkError::NeedPassphrase => "need_passphrase",
            LinkError::BadPassphrase => "bad_passphrase",
            LinkError::TooNew => "too_new",
        }
    }
}

/// 空口令（含全空白）视同不设。
pub fn passphrase_of(p: Option<&str>) -> Option<&str> {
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

/// 生成配置文本；`passphrase` 为空或 None 时不加口令。
pub fn encode(p: &LinkPayload, passphrase: Option<&str>) -> String {
    let json = serde_json::to_vec(p).expect("配置文本内容可序列化");
    let Some(pass) = passphrase_of(passphrase) else {
        return format!("{PREFIX}{}", armor(&json));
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
    format!("{PREFIX}{ENC_TAG}{}", armor(&raw))
}

fn check(bytes: &[u8]) -> [u8; CHECK_LEN] {
    let h = Sha256::digest(bytes);
    [h[0], h[1], h[2], h[3]]
}

/// base64url(校验‖bytes)。
fn armor(bytes: &[u8]) -> String {
    let mut out = check(bytes).to_vec();
    out.extend_from_slice(bytes);
    B64.encode(out)
}

/// [`armor`] 的逆：解不开或校验不符即不完整。
fn unarmor(s: &str) -> Result<Vec<u8>, LinkError> {
    let raw = B64.decode(s).map_err(|_| LinkError::Broken)?;
    if raw.len() < CHECK_LEN || raw[..CHECK_LEN] != check(&raw[CHECK_LEN..]) {
        return Err(LinkError::Broken);
    }
    Ok(raw[CHECK_LEN..].to_vec())
}

/// 去掉空白（含全角空格）与零宽字符：聊天软件常在长串里插这些。
fn compact(s: &str) -> String {
    s.chars()
        .filter(|c| {
            !c.is_whitespace() && !matches!(c, '\u{200b}'..='\u{200d}' | '\u{2060}' | '\u{feff}')
        })
        .collect()
}

/// 取 `#` 之后的负载；前缀大小写不敏感，前面可以有别的文字，末尾粘上的标点（含英文句号：
/// base64url 不含 `.`，`e1.` 的点也不会在末尾）去掉。
fn payload_of(link: &str) -> Result<String, LinkError> {
    let s = compact(link);
    let at = s
        .to_ascii_lowercase()
        .find(PREFIX)
        .ok_or(LinkError::Broken)?;
    let body = &s[at + PREFIX.len()..];
    let ok = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '=');
    let body = body.trim_end_matches(|c| !ok(c) || c == '.');
    if body.is_empty() || !body.chars().all(ok) {
        return Err(LinkError::Broken);
    }
    // `=` 只可能是补齐，个数不对也不计较
    Ok(body.replace('=', ""))
}

/// `e<数字>`：加口令格式的版本标签（`e1` 是当前版本，更大的是更新的版本）。
fn is_enc_tag(tag: &str) -> bool {
    tag.len() > 1 && tag.starts_with('e') && tag[1..].bytes().all(|b| b.is_ascii_digit())
}

/// 是否加了口令（只看格式，不解密；版本过新的加密格式也算）。
pub fn is_encrypted(link: &str) -> Result<bool, LinkError> {
    Ok(payload_of(link)?
        .split_once('.')
        .is_some_and(|(tag, _)| is_enc_tag(tag)))
}

/// 解析配置文本。加口令的缺口令报 [`LinkError::NeedPassphrase`]；未加口令的忽略口令。
pub fn decode(link: &str, passphrase: Option<&str>) -> Result<LinkPayload, LinkError> {
    let body = payload_of(link)?;
    let json = match body.split_once('.') {
        None => unarmor(&body)?,
        Some((tag, data)) if format!("{tag}.") == ENC_TAG => {
            // 外层校验不依赖口令：先查完整，坏了直接报不完整，不让用户白输口令
            let raw = unarmor(data)?;
            if raw.len() < SALT_LEN + NONCE_LEN + TAG_LEN {
                return Err(LinkError::Broken);
            }
            let pass = passphrase_of(passphrase).ok_or(LinkError::NeedPassphrase)?;
            decrypt(pass, &raw)?
        }
        // 更新的加密格式（e2. …）
        Some((tag, _)) if is_enc_tag(tag) => return Err(LinkError::TooNew),
        Some(_) => return Err(LinkError::Broken),
    };
    parse_json(&json)
}

/// `raw` 为已过外层校验的 salt‖nonce‖密文。
fn decrypt(pass: &str, raw: &[u8]) -> Result<Vec<u8>, LinkError> {
    let (salt, rest) = raw.split_at(SALT_LEN);
    let (nonce, ct) = rest.split_at(NONCE_LEN);
    let key = derive(pass, salt);
    // 校验已排除截断与改坏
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
    // 更新版本加的存储类型：格式版本不变，按「需升级」报，不说成损坏
    if p.backend == Backend::Unknown {
        return Err(LinkError::TooNew);
    }
    if Dek::from_key_string(&p.key).is_err() {
        return Err(LinkError::Broken);
    }
    Ok(p)
}

#[cfg(test)]
#[path = "link_tests.rs"]
mod tests;
