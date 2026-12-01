//! 远端格式级别的读取与自动升级（docs/design/sync-format-compat.md §4–5）。

use crate::backend::{Backend, LevelOutcome};
use crate::crypto::{Access, Dek, FORMAT_LEVEL, Meta};
use crate::devices;
use crate::error::SyncError;
use crate::learn::lane;
use crate::manifest;
use crate::remote;

/// 远端 meta 给出的本机权限；未初始化或 meta 读不懂时为 None（由同步本身报错）。
pub fn access(b: &dyn Backend) -> Result<Option<Access>, SyncError> {
    Ok(b.get(&manifest::meta_key())?
        .and_then(|raw| Meta::from_json(&raw).ok())
        .map(|m| m.access()))
}

/// 一次升级检查的结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Raise {
    /// 远端已在本机级别（或更高），以后不必再查。
    AtLevel,
    /// 本次把远端升到了本机级别。
    Raised,
    /// 名册里还有级别不够的设备（设备号），稍后再查。
    Blocked(Vec<String>),
    /// 服务端拒绝（官方同步知道还有旧设备登录着），文案来自服务端。
    Refused(String),
}

/// 远端级别低于本机时，若全部设备都支持本机级别就升级（先向服务端登记，再写 meta）。
///
/// 设备集合 = 名册 ∪ 有清单 ∪ 有学习通道的设备；info 缺失、读不出或未声明级别的都按 1。
/// `me` 视为已支持（本机 info 可能还没写到带 level 的新版）。
pub fn try_raise(b: &dyn Backend, dek: &Dek, me: &str) -> Result<Raise, SyncError> {
    let Some(raw) = b.get(&manifest::meta_key())? else {
        return Err(SyncError::NotInitialized);
    };
    let meta = Meta::from_json(&raw)?;
    if meta.read_level >= FORMAT_LEVEL && meta.write_level >= FORMAT_LEVEL {
        return Ok(Raise::AtLevel);
    }
    let roster = devices::list_devices(b, &dek.devinfo_key())?;
    let mut outdated: Vec<String> = roster
        .iter()
        .filter(|(dev, info)| dev != me && !info.as_ref().is_ok_and(|i| i.level >= FORMAT_LEVEL))
        .map(|(dev, _)| dev.clone())
        .collect();
    for dev in lane::learn_devices(b)? {
        if dev != me && !roster.iter().any(|(d, _)| *d == dev) {
            outdated.push(dev);
        }
    }
    if !outdated.is_empty() {
        outdated.sort();
        outdated.dedup();
        return Ok(Raise::Blocked(outdated));
    }
    if let LevelOutcome::DevicesOutdated(msg) = b.set_level(FORMAT_LEVEL, FORMAT_LEVEL)? {
        return Ok(Raise::Refused(msg));
    }
    remote::raise_level(b, dek, FORMAT_LEVEL)?;
    Ok(Raise::Raised)
}
