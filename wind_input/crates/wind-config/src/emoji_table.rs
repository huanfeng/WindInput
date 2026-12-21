//! 词表编辑器和配置接口共用的用户文件判定及新建逻辑。
use crate::{Config, EMOJI_MODULES, EMOJI_USER_DIR, EmojiModuleEntry};
use std::{fs, path::PathBuf};

/// 模块清单中的 user 也涵盖随数据层和定制层分发的非内置表。
/// 编辑与单表开关仅接受用户目录内真实存在的普通文件。
pub fn user_path(entry: &EmojiModuleEntry) -> Option<PathBuf> {
    let id = entry.id.as_str();
    if !entry.user
        || id.is_empty()
        || id.trim() != id
        || id.starts_with('.')
        || id.contains(['\\', '/', ':'])
        || id.chars().any(char::is_control)
        || entry.file != format!("{EMOJI_USER_DIR}/{id}.txt")
        || matches!(
            id.to_ascii_lowercase().as_str(),
            "emoji_word" | "emoji_category" | "frost_emoji" | "frost_others"
        )
        || EMOJI_MODULES.iter().any(|m| m.id.eq_ignore_ascii_case(id))
    {
        return None;
    }
    let root = Config::user_config_dir()?;
    let dir = root.join(EMOJI_USER_DIR);
    let path = root.join(&entry.file);
    let expected_dir = root.canonicalize().ok()?.join(EMOJI_USER_DIR);
    (fs::symlink_metadata(&path).ok()?.is_file()
        && dir.canonicalize().ok()? == expected_dir
        && path.canonicalize().ok()? == expected_dir.join(format!("{id}.txt")))
    .then_some(path)
}

/// 发布一份新词表。新建与导入共用，禁止覆盖已经存在的目标。
#[cfg(feature = "emoji-table-io")]
pub fn write_new(path: &std::path::Path, text: &str) -> std::io::Result<()> {
    use std::io::Write;
    write_new_with(path, |file| file.write_all(text.as_bytes()))
}

#[cfg(feature = "emoji-table-io")]
// 临时文件与目标同目录。写完并同步后才发布，目标已存在时绝不替换。
fn write_new_with(
    path: &std::path::Path,
    write: impl FnOnce(&mut fs::File) -> std::io::Result<()>,
) -> std::io::Result<()> {
    let dir = path.parent().ok_or(std::io::ErrorKind::InvalidInput)?;
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    write(tmp.as_file_mut())?;
    tmp.as_file().sync_all()?;
    tmp.persist_noclobber(path).map_err(|err| err.error)?;
    Ok(())
}

#[cfg(all(test, feature = "emoji-table-io"))]
#[path = "emoji_table_tests.rs"]
mod tests;
