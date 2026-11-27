//! 设备号与组号：短、可读、可手输，会拼进远端键。

use crate::crypto::random_bytes;

pub const MAX_ID_LEN: usize = 24;
/// 由名称生成时截到的长度。
const NAME_LEN: usize = 16;
const PORTABLE_SUFFIX: &str = "-portable";
/// 随机码长度。
const RANDOM_LEN: usize = 4;
/// 随机码字母表：去掉易混的 0/1/i/l/o。
const ALPHABET: &str = "23456789abcdefghjkmnpqrstuvwxyz";

/// `[a-z0-9-]`，长 1–24，不以 `-` 开头或结尾。
pub fn valid_id(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= MAX_ID_LEN
        && !s.starts_with('-')
        && !s.ends_with('-')
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// 名称转号：小写、非法字符换 `-`、合并连续 `-`、去首尾 `-`、按词截到 16 以内；结果为空返回 None。
pub fn id_from_name(name: &str) -> Option<String> {
    let mut out = String::new();
    for c in name.chars().map(|c| c.to_ascii_lowercase()) {
        let c = if c.is_ascii_lowercase() || c.is_ascii_digit() {
            c
        } else {
            '-'
        };
        if c != '-' || !out.ends_with('-') {
            out.push(c);
        }
    }
    let out = out.trim_matches('-');
    let mut cut = out.len().min(NAME_LEN);
    // 截断落在词中间时退到上一个 `-`，免得出现 `pixel-8-p` 这样的半截词
    if cut < out.len()
        && out.as_bytes()[cut] != b'-'
        && let Some(i) = out[..cut].rfind('-')
    {
        cut = i;
    }
    let out = out[..cut].trim_end_matches('-');
    (!out.is_empty()).then(|| out.to_string())
}

pub fn random_id() -> String {
    let alphabet = ALPHABET.as_bytes();
    random_bytes::<RANDOM_LEN>()
        .iter()
        .map(|b| alphabet[*b as usize % alphabet.len()] as char)
        .collect()
}

/// 默认设备号：取自名称，取不出则随机；绿色版加 `-portable`。
pub fn default_device_id(name: &str, portable: bool) -> String {
    default_device_id_from(&[name], portable)
}

/// 同 [`default_device_id`]，按序取第一个能派生出号的名称（如设备名、型号）。
pub fn default_device_id_from(names: &[&str], portable: bool) -> String {
    let base = names
        .iter()
        .find_map(|n| id_from_name(n))
        .unwrap_or_else(random_id);
    if portable {
        // 留出后缀位置，截短后可能露出尾 `-`
        let keep = MAX_ID_LEN - PORTABLE_SUFFIX.len();
        let head = base[..base.len().min(keep)].trim_end_matches('-');
        format!("{head}{PORTABLE_SUFFIX}")
    } else {
        base
    }
}

/// 重名时加序号：`n >= 2` 得 `<base>-<n>`，必要时截短 base 使总长不超限。
pub fn with_suffix(base: &str, n: u32) -> String {
    if n < 2 {
        return base.to_string();
    }
    let suffix = format!("-{n}");
    let keep = MAX_ID_LEN.saturating_sub(suffix.len());
    let head = &base[..base.len().min(keep)];
    format!("{}{suffix}", head.trim_end_matches('-'))
}

#[cfg(test)]
#[path = "ids_tests.rs"]
mod tests;
