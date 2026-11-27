//! 旧版移动端把引擎运行时状态放在用户目录 redb 旁的派生目录（`userdata.redb.state/`），
//! 新版与桌面一样放本机状态目录。打开 store 前把旧目录整体搬过去，见 `docs/design/sync-mobile-dir.md` §5。

use std::path::Path;

/// 派生目录里 `device.toml` 记的 dir_id（协调器 `StateChoice::Derived` 的取值）。
pub const DERIVED_DIR_ID: &str = "derived";

/// 把派生目录 `old` 迁到本机状态目录 `new`。返回 `true` = 用 `new`；`false` = 本次仍用 `old`
/// （按派生布局打开，dir_id 取 [`DERIVED_DIR_ID`]）。
///
/// - `old` 不在：全新安装或已迁完，用 `new`。
/// - `new` 已有内容：不覆盖，旧目录原样留着，用 `new`。
/// - 否则复制到 `new` 旁的暂存目录（用户目录与本机目录可能不在同一文件系统，不能 rename），
///   把 `device.toml` 的 dir_id 改记成 `dir_id`（否则打开时换新设备 id），再改名到位、删旧目录。
///   任何一步失败都清掉暂存、保留旧目录并 WARN，下次启动再试。
pub fn relocate_derived_state(old: &Path, new: &Path, dir_id: &str) -> bool {
    if !old.is_dir() {
        return true;
    }
    if has_entries(new) {
        tracing::warn!(
            "本机状态目录 {} 已有内容，不再迁入旧目录 {}（旧目录保留）",
            new.display(),
            old.display()
        );
        return true;
    }
    // 持旧目录的单写者锁：有人正用着就不搬，本次照旧
    let lock = match wind_userdata::device::try_lock(old) {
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
    let staging = {
        let mut s = new.as_os_str().to_os_string();
        s.push(".migrating");
        std::path::PathBuf::from(s)
    };
    let moved = (|| -> anyhow::Result<()> {
        let _ = std::fs::remove_dir_all(&staging);
        copy_dir(old, &staging)?;
        wind_userdata::device::rebind_dir_id(&staging, DERIVED_DIR_ID, dir_id)?;
        if new.is_dir() {
            std::fs::remove_dir(new)?;
        }
        std::fs::rename(&staging, new)?;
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
    drop(lock);
    match std::fs::remove_dir_all(old) {
        Ok(()) => tracing::info!("运行时状态已迁到 {}", new.display()),
        Err(e) => tracing::warn!(
            "运行时状态已迁到 {}，旧目录 {} 删除失败：{e}",
            new.display(),
            old.display()
        ),
    }
    true
}

fn has_entries(dir: &Path) -> bool {
    std::fs::read_dir(dir).is_ok_and(|mut it| it.next().is_some())
}

/// 递归复制（锁文件也照拷：它只是 flock 的载体，内容为空）。
fn copy_dir(from: &Path, to: &Path) -> anyhow::Result<()> {
    std::fs::create_dir_all(to)?;
    for e in std::fs::read_dir(from)? {
        let e = e?;
        let (src, dst) = (e.path(), to.join(e.file_name()));
        let ty = e.file_type()?;
        if ty.is_dir() {
            copy_dir(&src, &dst)?;
        } else {
            std::fs::copy(&src, &dst)?;
        }
    }
    Ok(())
}

#[cfg(test)]
#[path = "state_relocate_tests.rs"]
mod tests;
