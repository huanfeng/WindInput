//! 文件名清洗与落盘路径。对方给的名字与 mime 一律不可信，只用清洗后的名字落盘。

use std::io;
use std::path::{Path, PathBuf};

/// 清洗后名字的字符上限（含扩展名）。
pub const MAX_NAME_CHARS: usize = 120;
/// 字节上限：给 ` (999)` 与 `.part` 留余量，避开常见文件系统的 255 字节限制。
pub const MAX_NAME_BYTES: usize = 200;
/// 空名的回退。
pub const FALLBACK_NAME: &str = "未命名";
/// 本功能落盘中的临时后缀：专属，不与浏览器等的 `.part` 混淆。
pub const PART_SUFFIX: &str = ".qfpart";
/// 截断时视为扩展名的最大长度，更长的不当扩展名。
const MAX_EXT_CHARS: usize = 16;

/// 清洗对方给的文件名：结果非空、不含路径分隔符、不是 `.`/`..`、不是 Windows 保留名。
pub fn sanitize(raw: &str) -> String {
    // 取最后一个有效路径段
    let seg = raw
        .split(['/', '\\'])
        .rev()
        .find(|s| !s.trim_matches(['.', ' ']).is_empty())
        .unwrap_or("");
    let mut s: String = seg
        .chars()
        .filter(|c| !c.is_control() && !is_bidi_control(*c))
        .map(|c| if is_win_illegal(c) { '_' } else { c })
        .collect();
    // 开头的点会成隐藏文件，结尾的点和空格 Windows 会吞掉
    s = s.trim_start_matches(['.', ' ']).to_string();
    s = s.trim_end_matches(['.', ' ']).to_string();
    // 先加保留名前缀再截断，保证结果不超上限且幂等
    if is_reserved(&s) {
        s.insert(0, '_');
    }
    s = truncate(&s);
    if s.is_empty() {
        return FALLBACK_NAME.to_string();
    }
    s
}

/// 是否 Windows 保留设备名（含带扩展名形式，如 `CON.txt`）。
pub fn is_reserved(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or("").trim_end_matches(' ');
    let up = stem.to_ascii_uppercase();
    if matches!(up.as_str(), "CON" | "PRN" | "AUX" | "NUL") {
        return true;
    }
    let mut cs = up.chars();
    let head: String = cs.by_ref().take(3).collect();
    let tail: Vec<char> = cs.collect();
    (head == "COM" || head == "LPT")
        && tail.len() == 1
        && matches!(tail[0], '1'..='9' | '\u{b9}' | '\u{b2}' | '\u{b3}')
}

fn is_bidi_control(c: char) -> bool {
    matches!(
        c,
        '\u{200e}' | '\u{200f}' | '\u{061c}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'
    )
}

fn is_win_illegal(c: char) -> bool {
    matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*')
}

/// 截到字符与字节上限，尽量保留扩展名；截后结尾的点和空格再去一次。
fn truncate(s: &str) -> String {
    if s.chars().count() <= MAX_NAME_CHARS && s.len() <= MAX_NAME_BYTES {
        return s.to_string();
    }
    let (stem, ext) = match split_ext(s) {
        Some((stem, ext)) if ext.chars().count() <= MAX_EXT_CHARS => (stem, Some(ext)),
        _ => (s, None),
    };
    let ext_part = ext.map(|e| format!(".{e}")).unwrap_or_default();
    let max_chars = MAX_NAME_CHARS - ext_part.chars().count();
    let max_bytes = MAX_NAME_BYTES - ext_part.len();
    let mut out = String::new();
    for c in stem.chars().take(max_chars) {
        if out.len() + c.len_utf8() > max_bytes {
            break;
        }
        out.push(c);
    }
    let out = out.trim_end_matches(['.', ' ']);
    if out.is_empty() {
        return String::new();
    }
    format!("{out}{ext_part}")
}

/// 收到后不自动接收、要用户确认的扩展名：可执行、脚本、安装包、快捷方式等（不区分大小写）。
const RISKY_EXTS: &[&str] = &[
    "exe",
    "com",
    "scr",
    "msi",
    "msp",
    "bat",
    "cmd",
    "ps1",
    "psm1",
    "vbs",
    "vbe",
    "js",
    "jse",
    "wsf",
    "wsh",
    "hta",
    "lnk",
    "url",
    "jar",
    "reg",
    "dll",
    "cpl",
    "appimage",
    "sh",
    "apk",
    "dmg",
    "pkg",
    "pif",
    "msix",
    "msixbundle",
    "appx",
    "appxbundle",
    "appinstaller",
    "application",
    "msc",
    "scf",
    "inf",
    "ps1xml",
    "psd1",
    "vb",
    "wsc",
    "chm",
    "desktop",
    "command",
    "deb",
    "rpm",
    "run",
    "iso",
    "img",
    "vhd",
    "vhdx",
];

/// 文件名的最后一个扩展名是否属可执行 / 脚本 / 快捷方式类（见 [`RISKY_EXTS`]）。`name` 应已清洗。
pub fn is_risky_ext(name: &str) -> bool {
    name.rsplit_once('.')
        .is_some_and(|(_, ext)| RISKY_EXTS.iter().any(|r| r.eq_ignore_ascii_case(ext)))
}

/// 按最后一个点拆成（主名, 扩展名）；没有点、主名或扩展名为空时返回 None。
fn split_ext(name: &str) -> Option<(&str, &str)> {
    let (stem, ext) = name.rsplit_once('.')?;
    (!stem.is_empty() && !ext.is_empty()).then_some((stem, ext))
}

/// mime → 扩展名（不含点）。忽略大小写与参数。
pub fn ext_for_mime(mime: &str) -> Option<&'static str> {
    let m = mime
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    Some(match m.as_str() {
        "image/png" => "png",
        "image/jpeg" | "image/jpg" => "jpg",
        "image/webp" => "webp",
        "image/gif" => "gif",
        "image/bmp" | "image/x-ms-bmp" => "bmp",
        "image/heic" => "heic",
        "image/heif" => "heif",
        "image/avif" => "avif",
        "text/plain" => "txt",
        "application/pdf" => "pdf",
        "application/zip" => "zip",
        _ => return None,
    })
}

/// 先清洗；已有像样的扩展名（1–8 个 ASCII 字母数字）就保留，否则按 mime 补（补后再清洗以守住长度）。
pub fn with_ext(name: &str, mime: &str) -> String {
    let name = sanitize(name);
    let has_ext = split_ext(&name).is_some_and(|(_, e)| {
        (1..=8).contains(&e.len()) && e.chars().all(|c| c.is_ascii_alphanumeric())
    });
    match ext_for_mime(mime) {
        Some(ext) if !has_ext => sanitize(&format!("{name}.{ext}")),
        _ => name,
    }
}

/// 目录内一个尚不存在的路径：`名.ext`、`名 (2).ext`……；`名.ext.qfpart` 已在（他人正在收）也跳过。
/// `name` 必须是 [`sanitize`] 的结果，否则报 `InvalidInput`；拼出的路径父目录不等于 `dir` 也报错。
///
/// 这里只挑名字，落盘协议由调用方保证：
/// - 临时文件 = 返回路径加 [`PART_SUFFIX`]；
/// - 创建临时文件必须 `create_new`，遇 `AlreadyExists` 重新挑名；
/// - 最终改名必须不覆盖：Linux/mac 用 `hard_link` + 删 `.part`（或 `renameat2` NOREPLACE），
///   Windows 用不带 `MOVEFILE_REPLACE_EXISTING` 的 `MoveFileEx`；目标已存在则重新挑名。
pub fn unique_path(dir: &Path, name: &str) -> io::Result<PathBuf> {
    let bad = || io::Error::new(io::ErrorKind::InvalidInput, "文件名不合法");
    if name.is_empty() || name == "." || name == ".." || sanitize(name) != name {
        return Err(bad());
    }
    let (stem, ext) = match split_ext(name) {
        Some((s, e)) => (s, format!(".{e}")),
        None => (name, String::new()),
    };
    for n in 1..=9999u32 {
        let file = if n == 1 {
            name.to_string()
        } else {
            format!("{stem} ({n}){ext}")
        };
        let p = dir.join(&file);
        if p.parent() != Some(dir) || p.file_name() != Some(std::ffi::OsStr::new(&file)) {
            return Err(bad());
        }
        if !taken(&p) && !taken(&dir.join(format!("{file}{PART_SUFFIX}"))) {
            return Ok(p);
        }
    }
    Err(io::Error::new(io::ErrorKind::AlreadyExists, "同名文件过多"))
}

/// 默认文件名 `<前缀>-<yyyyMMdd-HHmmss>.<ext>`：`unix_secs` 加上 `offset_secs`（本地相对 UTC 的秒数）后的时刻。
pub fn default_name(prefix: &str, unix_secs: u64, offset_secs: i32, ext: &str) -> String {
    let local = (unix_secs as i64 + offset_secs as i64).max(0) as u64;
    format!("{prefix}-{}.{ext}", crate::backup::stamp(local))
}

/// 本机时区在 `unix_secs` 那一刻相对 UTC 的秒数；取不到为 0。
pub fn local_offset_secs(unix_secs: u64) -> i32 {
    use chrono::{Offset, TimeZone};
    chrono::Local
        .timestamp_opt(unix_secs as i64, 0)
        .single()
        .map_or(0, |t| t.offset().fix().local_minus_utc())
}

/// 已存在（含悬空链接）。
fn taken(p: &Path) -> bool {
    p.symlink_metadata().is_ok()
}

/// 按魔数认图片格式；认不出返回 None。
pub fn sniff_image_mime(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("image/png")
    } else if bytes.starts_with(b"\xff\xd8\xff") {
        Some("image/jpeg")
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some("image/gif")
    } else if bytes.len() >= 12 && bytes.starts_with(b"RIFF") && &bytes[8..12] == b"WEBP" {
        Some("image/webp")
    } else if bytes.len() >= 14 && bytes.starts_with(b"BM") {
        Some("image/bmp")
    } else {
        None
    }
}

#[cfg(test)]
#[path = "name_tests.rs"]
mod tests;
