//! 处理冲突副本：保留当前文件，或用副本覆盖当前文件。

use super::*;

impl Runner {
    /// `resolve_conflict {path, action}`：`keep_current` 删掉副本，`use_copy` 把副本内容写回原文件再删副本。
    ///
    /// `path` 必须是用户目录里现存的冲突副本（以 [`FsLocal::conflict_files`] 为准），不接受别的路径。
    /// 覆盖走与同步写入同一套写法（编辑会话、原子写入、重载）；覆盖后的内容与上次同步的不同，
    /// 作为本机改动参与下一轮。
    pub(super) fn cmd_resolve_conflict(&mut self, args: &Value) -> Result<Value, String> {
        let path = str_arg(args, "path").ok_or("缺少冲突副本路径")?.to_string();
        let action = str_arg(args, "action").unwrap_or_default();
        if !matches!(action, "keep_current" | "use_copy") {
            return Err("未知的处理方式".into());
        }
        let mut local = FsLocal::new(
            self.cfg.userdata_dir.clone(),
            self.cfg.link.clone(),
            self.echo.clone(),
        );
        if !local.conflict_files().contains(&path) {
            return Err("这份冲突副本已经不在了".into());
        }
        if action == "use_copy" {
            let original =
                wind_sync::merge::conflict_original(&path).ok_or("认不出这份副本对应的原文件")?;
            let bytes = std::fs::read(self.abs(&path)).map_err(|e| format!("读取副本失败: {e}"))?;
            local.write_batch(&[(original, bytes)]).map_err(|e| {
                // 「稍后重试」是给同步轮次内部用的标记，不给用户看
                let msg = e.0.strip_prefix(crate::local::RETRY_TAG).unwrap_or(&e.0);
                format!("覆盖原文件失败: {msg}")
            })?;
            // 覆盖写入被当作回声忽略了：实时模式要自己排一轮，别等到下一个间隔
            if self.settings.mode.watches_files() {
                self.debounce_until = Some(Instant::now() + self.cfg.timing.debounce);
            }
        }
        std::fs::remove_file(self.abs(&path)).map_err(|e| format!("删除副本失败: {e}"))?;
        self.conflicts = local.conflict_files();
        // 覆盖后的原文件与上次同步的不同：重新数一遍未同步的改动
        self.scan_local_dirty();
        self.report();
        Ok(json!({ "ok": true, "conflicts": self.conflicts.len() }))
    }
}
