//! 远端会话：创建同步库、用同步密钥加入、重置、回收 blob。

use crate::backend::Backend;
use crate::crypto::{Access, CryptoError, Dek, FORMAT_LEVEL, Meta};
use crate::error::SyncError;
use crate::manifest::{self, Manifest};
use std::collections::BTreeSet;

fn read_meta(b: &dyn Backend) -> Result<Meta, SyncError> {
    let raw = b
        .get(&manifest::meta_key())?
        .ok_or(SyncError::NotInitialized)?;
    Ok(Meta::from_json(&raw)?)
}

/// 本机按格式级别对远端的权限要求（docs/design/sync-format-compat.md §4）。
pub fn require_access(meta: &Meta, need: Access) -> Result<(), SyncError> {
    match (meta.access(), need) {
        (Access::None, _) => Err(SyncError::NeedsUpdate(crate::error::UPDATE_TO_READ.into())),
        (Access::ReadOnly, Access::ReadWrite) => {
            Err(SyncError::NeedsUpdate(crate::error::UPDATE_TO_WRITE.into()))
        }
        _ => Ok(()),
    }
}

/// 会写/删远端数据的命令（重置、移除设备、回收…）前调用：远端级别高于本机写入级别则拒绝。
/// 远端未初始化或 meta 读不懂时放行，由各命令自己的检查处理。
pub fn check_writable(b: &dyn Backend) -> Result<(), SyncError> {
    check_access(b, Access::ReadWrite)
}

/// 只读远端、据此改本机的命令（加入设备组、认领设备号）前调用：远端级别高于本机读取级别则拒绝，
/// 免得读不懂的清单被当成「远端没有」而删掉本机内容。
pub fn check_readable(b: &dyn Backend) -> Result<(), SyncError> {
    check_access(b, Access::ReadOnly)
}

fn check_access(b: &dyn Backend, need: Access) -> Result<(), SyncError> {
    match b.get(&manifest::meta_key())? {
        Some(raw) => match Meta::from_json(&raw) {
            Ok(m) => require_access(&m, need),
            Err(_) => Ok(()),
        },
        None => Ok(()),
    }
}

/// 把远端格式级别升到 `target`（读写同升、只升不降）。返回是否真的改了 meta。
/// 调用方须先确认所有设备都支持 `target`，并先经 [`Backend::set_level`] 向服务端登记。
///
/// 只改两个级别字段，其余字段（含本机不认识的）原样保留。写之前再读一次，meta 被删（重置进行中）
/// 或被改写就放弃，不把旧 meta 写回去。
pub fn raise_level(b: &dyn Backend, dek: &Dek, target: u32) -> Result<bool, SyncError> {
    if target > FORMAT_LEVEL {
        return Err(SyncError::Local(format!("本机不支持格式级别 {target}")));
    }
    let key = manifest::meta_key();
    let raw = b.get(&key)?.ok_or(SyncError::NotInitialized)?;
    let meta = Meta::from_json(&raw)?;
    if !meta.verify(dek) {
        return Err(CryptoError::BadKey.into());
    }
    if meta.read_level >= target && meta.write_level >= target {
        return Ok(false);
    }
    let mut v: serde_json::Value =
        serde_json::from_slice(&raw).map_err(|_| CryptoError::UnsupportedMeta)?;
    let obj = v.as_object_mut().ok_or(CryptoError::UnsupportedMeta)?;
    obj.insert("read_level".into(), meta.read_level.max(target).into());
    obj.insert("write_level".into(), meta.write_level.max(target).into());
    let out = serde_json::to_vec_pretty(&v).expect("meta 可序列化");
    if b.get(&key)?.as_deref() != Some(raw.as_slice()) {
        return Err(SyncError::Local(
            "远端 meta 在升级期间被改动，稍后再试".into(),
        ));
    }
    b.put(&key, &out)?;
    // 回读核对：并发重置写出了别的密钥的 meta 时不算成功
    let back = read_meta(b)?;
    if !back.verify(dek) || back.read_level < target || back.write_level < target {
        return Err(SyncError::Local("升级远端格式级别后回读不一致".into()));
    }
    Ok(true)
}

/// 首次启用：生成同步密钥并写 meta.json。远端已有 meta 则拒绝（不覆盖）。
pub fn init_remote(b: &dyn Backend) -> Result<Dek, SyncError> {
    let dek = Dek::generate();
    init_remote_with(b, &dek)?;
    Ok(dek)
}

/// 同 [`init_remote`]，但用调用方已生成（并已在本机保存）的密钥。
pub fn init_remote_with(b: &dyn Backend, dek: &Dek) -> Result<(), SyncError> {
    if b.get(&manifest::meta_key())?.is_some() {
        return Err(SyncError::AlreadyInitialized);
    }
    let meta = Meta::new(dek).to_json();
    b.put(&manifest::meta_key(), &meta)?;
    // 并发首次初始化：后写覆盖先写。回读核对，输了就按「已初始化」处理，让用户改用同步密钥加入。
    // 同步引擎要求 meta 已存在才会上传任何 blob/清单，所以输家此前没有留下数据。
    if b.get(&manifest::meta_key())?.as_deref() != Some(meta.as_slice()) {
        return Err(SyncError::AlreadyInitialized);
    }
    Ok(())
}

/// 新设备粘贴同步密钥加入（用 meta 里的校验值核对）。
pub fn join_with_key(b: &dyn Backend, key: &str) -> Result<Dek, SyncError> {
    // 解析失败与校验失败对用户是同一件事：同步密钥不对
    let dek = Dek::from_key_string(key).map_err(|_| CryptoError::BadKey)?;
    if !read_meta(b)?.verify(&dek) {
        return Err(CryptoError::BadKey.into());
    }
    Ok(dek)
}

/// 重置远端：删光 `windinput-sync/v1/` 下所有对象，再生成新同步密钥并写 meta。
/// 之后各设备以自己的本地内容为准重新上传。调用方负责取得用户的明确确认。
pub fn reset_remote(b: &dyn Backend) -> Result<Dek, SyncError> {
    let dek = Dek::generate();
    reset_remote_with(b, &dek)?;
    Ok(dek)
}

/// 同 [`reset_remote`]，但用调用方已生成（并已在本机保存）的密钥。
pub fn reset_remote_with(b: &dyn Backend, dek: &Dek) -> Result<(), SyncError> {
    // 旧版不能清空新版本升级过的库：会删掉它读不懂的数据
    check_writable(b)?;
    let meta = Meta::new(dek).to_json();
    // 先删 meta：中途失败时远端是「未初始化」，旧库各设备的同步轮就此停下，不会在半毁的远端上
    // 把已删的设备当作清除；新 meta 最后写，重试即可
    b.delete(&manifest::meta_key())?;
    let root = format!("{}/", manifest::ROOT);
    for o in b.list(&root)? {
        if !manifest::listed_within(&o.key, &root) || o.key == manifest::meta_key() {
            continue;
        }
        b.delete(&o.key)?;
    }
    b.put(&manifest::meta_key(), &meta)?;
    Ok(())
}

/// 各设备最新两代清单引用的 blob 键。`keys` 是列举到的键，只看其中的清单。
/// 读不出来的清单返回错误：不能确定它引用了什么。
pub fn referenced_blobs<'a>(
    b: &dyn Backend,
    dek: &Dek,
    keys: impl IntoIterator<Item = &'a str>,
) -> Result<BTreeSet<String>, SyncError> {
    Ok(referenced_blob_paths(b, dek, keys)?.into_keys().collect())
}

/// 同 [`referenced_blobs`]，并带上引用它的远端逻辑路径（同内容的多个路径都列出）。
pub fn referenced_blob_paths<'a>(
    b: &dyn Backend,
    dek: &Dek,
    keys: impl IntoIterator<Item = &'a str>,
) -> Result<std::collections::BTreeMap<String, BTreeSet<String>>, SyncError> {
    let files = dek.files_key();
    let mut gens: std::collections::BTreeMap<String, Vec<u64>> = Default::default();
    for k in keys {
        if let Some((d, g)) = manifest::parse_manifest_key(k) {
            gens.entry(d).or_default().push(g);
        }
    }
    let mut referenced: std::collections::BTreeMap<String, BTreeSet<String>> = Default::default();
    for (dev, mut gs) in gens {
        gs.sort_unstable_by(|a, b| b.cmp(a));
        for g in gs.into_iter().take(manifest::KEEP_GENS as usize) {
            let Some(raw) = b.get(&manifest::manifest_key(&dev, g))? else {
                continue;
            };
            let m = Manifest::decode(&files, &dev, g, &raw)?;
            for (path, e) in m.files.iter().filter(|(_, e)| !e.deleted) {
                referenced
                    .entry(manifest::blob_key(&crate::crypto::blob_id(&files, &e.hash)))
                    .or_default()
                    .insert(path.clone());
            }
        }
    }
    Ok(referenced)
}

/// 调用方须已按格式级别确认可写（引擎在本轮开头判过，只拉取时不回收），这里不再多读一次 meta。
///
/// 回收：任一设备最新两代清单都不引用、且修改时间早于 `now - min_age_secs` 的 blob。
/// 返回被删的 blob 键。后端给不出修改时间的 blob 一律保留。
pub fn gc_blobs(
    b: &dyn Backend,
    dek: &Dek,
    now: u64,
    min_age_secs: u64,
) -> Result<Vec<String>, SyncError> {
    let listed = b.list(&manifest::devices_prefix())?;
    let referenced = referenced_blobs(b, dek, listed.iter().map(|o| o.key.as_str()))?;
    let mut removed = Vec::new();
    let blobs = manifest::blobs_prefix();
    for o in b.list(&blobs)? {
        let old = o.modified.is_some_and(|t| t + min_age_secs <= now);
        if old
            && o.key.starts_with(&blobs)
            && manifest::safe_key(&o.key)
            && !referenced.contains(&o.key)
        {
            b.delete(&o.key)?;
            removed.push(o.key);
        }
    }
    Ok(removed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::MemBackend;

    #[test]
    fn join_with_key_accepts_own_and_rejects_foreign() {
        let b = MemBackend::new();
        let dek = init_remote(&b).unwrap();
        assert_eq!(join_with_key(&b, &dek.to_key_string()).unwrap(), dek);
        assert!(join_with_key(&b, &Dek::generate().to_key_string()).is_err());
        assert!(join_with_key(&b, "garbage").is_err());
    }

    #[test]
    fn reset_clears_everything_then_writes_new_key_meta() {
        let b = MemBackend::new();
        let old = init_remote(&b).unwrap();
        b.raw_put("windinput-sync/v1/blobs/x", vec![1]);
        b.raw_put("other/keep", vec![1]);
        let fresh = reset_remote(&b).unwrap();
        assert_eq!(b.keys("windinput-sync/"), vec![manifest::meta_key()]);
        assert_eq!(b.keys("other/").len(), 1);
        assert_ne!(old, fresh);
        assert!(join_with_key(&b, &old.to_key_string()).is_err());
        assert_eq!(join_with_key(&b, &fresh.to_key_string()).unwrap(), fresh);
    }

    #[test]
    fn reset_skips_keys_outside_the_sync_root() {
        let b = MemBackend::new();
        init_remote(&b).unwrap();
        b.raw_put("windinput-sync/v1/blobs/x", vec![1]);
        b.raw_put("other/keep", vec![1]);
        b.raw_put("windinput-sync/v10/keep", vec![1]);
        reset_remote(&crate::backend::ListIgnoresPrefix(b.clone())).unwrap();
        assert_eq!(b.keys("windinput-sync/v1/"), vec![manifest::meta_key()]);
        assert_eq!(b.keys("other/").len(), 1);
        assert_eq!(b.keys("windinput-sync/v10/").len(), 1);
    }
}
