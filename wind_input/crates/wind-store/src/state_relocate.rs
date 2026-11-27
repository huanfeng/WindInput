//! 旧版移动端把引擎运行时状态放在用户目录 redb 旁的派生目录（`userdata.redb.state/`），
//! 新版与桌面一样放本机状态目录。打开 store 前把旧目录整体搬过去，见 `docs/design/sync-mobile-dir.md` §5。

use std::path::Path;
use wind_userdata::device::{Lock, load_existing, try_lock};

/// 派生目录里 `device.toml` 记的 dir_id（协调器 `StateChoice::Derived` 的取值）。
pub const DERIVED_DIR_ID: &str = "derived";

/// 把派生目录 `old` 迁到本机状态目录 `new`。返回 `true` = 用 `new`；`false` = 本次仍用 `old`
/// （按派生布局打开，dir_id 取 [`DERIVED_DIR_ID`]）。
///
/// - `old` 不在：全新安装或已迁完，用 `new`。
/// - `new` 已有内容：不覆盖，用 `new`；旧目录是本程序迁过的残留（设备 id 相同，或只剩锁文件）就删掉，否则保留。
/// - 否则持旧目录的锁复制到 `new` 旁的暂存目录（用户目录与本机目录可能不在同一文件系统，不能 rename），
///   把 `device.toml` 的 dir_id 改记成 `dir_id`（否则打开时换新设备 id），逐个落盘后改名到位，最后删旧目录。
///   任何一步失败都清掉暂存、保留旧目录并 WARN，下次启动再试。
pub fn relocate_derived_state(old: &Path, new: &Path, dir_id: &str) -> bool {
    if !old.is_dir() {
        return true;
    }
    if has_entries(new) {
        // 旧目录被占着就只是不清理，照样用新位置
        if let Ok(Some(lock)) = try_lock(old) {
            settle_leftover(old, new, lock);
        }
        return true;
    }
    // 有人正用着就不搬，本次照旧
    let lock = match try_lock(old) {
        Ok(Some(l)) => l,
        Ok(None) => {
            tracing::warn!("旧状态目录 {} 正被占用，本次不迁移", old.display());
            return false;
        }
        Err(e) => {
            tracing::warn!("旧状态目录 {} 加锁失败，本次不迁移：{e}", old.display());
            return false;
        }
    };
    // 拿锁前别的实例可能刚迁完
    if has_entries(new) {
        settle_leftover(old, new, lock);
        return true;
    }
    let staging = {
        let mut s = new.as_os_str().to_os_string();
        s.push(".migrating");
        std::path::PathBuf::from(s)
    };
    let moved = (|| -> anyhow::Result<()> {
        // 上次中断留下的半截暂存：整个丢掉重来
        let _ = std::fs::remove_dir_all(&staging);
        copy_dir(old, &staging)?;
        wind_userdata::device::rebind_dir_id(&staging, DERIVED_DIR_ID, dir_id)?;
        if new.is_dir() {
            std::fs::remove_dir(new)?;
        }
        std::fs::rename(&staging, new)?;
        // 新目录项与新建的上级目录都落盘之后才能删旧的：否则掉电会两头都丢
        for dir in new.ancestors().skip(1).take(3) {
            if dir.is_dir() {
                sync_dir(dir)?;
            }
        }
        Ok(())
    })();
    if let Err(e) = moved {
        let _ = std::fs::remove_dir_all(&staging);
        tracing::warn!(
            "运行时状态迁移失败，本次仍用旧目录 {}：{e:#}",
            old.display()
        );
        return false;
    }
    match remove_locked(old, lock) {
        Ok(()) => tracing::info!("运行时状态已迁到 {}", new.display()),
        Err(e) => tracing::warn!(
            "运行时状态已迁到 {}，旧目录 {} 删除失败：{e}",
            new.display(),
            old.display()
        ),
    }
    true
}

/// `new` 已有内容时的旧目录：设备 id 与 `new` 相同（迁完没来得及删）或只剩锁文件就删，否则保留。
fn settle_leftover(old: &Path, new: &Path, lock: Lock) {
    let old_id = load_existing(old);
    let only_lock = std::fs::read_dir(old).is_ok_and(|it| {
        it.flatten()
            .all(|e| e.file_name() == "lock" && e.path().is_file())
    });
    if only_lock || (old_id.is_some() && old_id == load_existing(new)) {
        match remove_locked(old, lock) {
            Ok(()) => tracing::info!("已清理迁移残留的旧状态目录 {}", old.display()),
            Err(e) => tracing::warn!("迁移残留的旧状态目录 {} 删除失败：{e}", old.display()),
        }
    } else {
        tracing::warn!(
            "本机状态目录 {} 已有内容，不再迁入旧目录 {}（旧目录保留）",
            new.display(),
            old.display()
        );
    }
}

/// 持着锁删：删完之前别的实例拿不到锁，不会在中途把旧目录当成可用的再打开。
fn remove_locked(dir: &Path, lock: Lock) -> std::io::Result<()> {
    let r = std::fs::remove_dir_all(dir);
    drop(lock);
    r
}

fn has_entries(dir: &Path) -> bool {
    std::fs::read_dir(dir).is_ok_and(|mut it| it.next().is_some())
}

/// 递归复制，每个文件与目录都落盘（锁文件也照拷：它只是 flock 的载体，内容为空）。
fn copy_dir(from: &Path, to: &Path) -> anyhow::Result<()> {
    std::fs::create_dir_all(to)?;
    for e in std::fs::read_dir(from)? {
        let e = e?;
        let (src, dst) = (e.path(), to.join(e.file_name()));
        if e.file_type()?.is_dir() {
            copy_dir(&src, &dst)?;
        } else {
            std::fs::copy(&src, &dst)?;
            std::fs::File::open(&dst)?.sync_all()?;
        }
    }
    sync_dir(to)?;
    Ok(())
}

/// 目录项落盘。只在 Unix 上做（迁移只发生在移动端）；别的平台打不开目录句柄，跳过。
fn sync_dir(dir: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    std::fs::File::open(dir)?.sync_all()?;
    #[cfg(not(unix))]
    let _ = dir;
    Ok(())
}

#[cfg(test)]
#[path = "state_relocate_tests.rs"]
mod tests;
