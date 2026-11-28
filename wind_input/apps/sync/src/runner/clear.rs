//! 清除本机同步配置：回到从未配置的样子，不碰用户目录与远端。

use super::*;

/// 学习数据基线目录：清除时保留，重新加入同一个库走 Rejoin，不把已计入他机合计的本地数据再算一遍。
const KEEP: &[&str] = &["learn"];

/// 删掉目录下除 [`KEEP`] 外的全部内容（目录本身留着）；目录不存在算成功。返回第一个失败。
fn clear_dir(dir: &Path) -> Result<(), String> {
    let rd = match std::fs::read_dir(dir) {
        Ok(rd) => rd,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(format!("读取同步状态目录失败: {e}")),
    };
    let mut first = None;
    for e in rd.flatten() {
        if KEEP.iter().any(|k| e.file_name() == *k) {
            continue;
        }
        let p = e.path();
        let r = if e.file_type().is_ok_and(|t| t.is_dir()) {
            std::fs::remove_dir_all(&p)
        } else {
            std::fs::remove_file(&p)
        };
        if let Err(err) = r
            && err.kind() != std::io::ErrorKind::NotFound
        {
            first.get_or_insert(format!("删除 {} 失败: {err}", p.display()));
        }
    }
    first.map_or(Ok(()), Err)
}

impl Runner {
    /// 换成新设备的状态（设备号按当前设置派生），在被用到之前不落盘。
    pub(super) fn reset_fresh_state(&mut self) {
        let (id, source) =
            default_device_id(&self.settings, &self.cfg.device_hint, self.cfg.portable);
        self.state = statefile::fresh(&id, source);
        self.cleared = true;
    }

    /// 删机密、设置文件与同步状态目录（学习数据基线除外），内存里的设置、机密与状态换成默认。
    /// 机密删不掉就什么都不动、回错误；之后的删除有失败也照样重置内存（机密已删），回第一个错误，重试即可。
    pub(super) fn cmd_clear_config(&mut self, args: &Value) -> Result<Value, String> {
        if args.get("confirm").and_then(Value::as_bool) != Some(true) {
            return Err(
                "清除同步配置会删掉本机的存储密码与同步密钥，须明确确认（confirm=true）".into(),
            );
        }
        // 先吊销官方同步令牌（失败不阻塞），再删本地机密
        self.revoke_for_clear();
        // 机密先删：macOS 的 Keychain 条目名记在状态目录里，先删目录就找不到条目了
        if let Err(e) = self.cfg.secrets.delete() {
            let e = format!("清除机密存储失败: {e}");
            log!("{e}");
            return Err(e);
        }
        let mut first = None;
        match std::fs::remove_file(&self.cfg.settings_file) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                first.get_or_insert(format!("删除同步设置失败: {e}"));
            }
            _ => {}
        }
        if let Err(e) = clear_dir(&self.cfg.state_dir) {
            first.get_or_insert(e);
        }

        self.settings = SyncSettings::default();
        self.secrets = Secrets::default();
        self.secret_error = None;
        self.reset_fresh_state();
        lock(&self.echo).clear();
        self.clear_halt_after_round = false;
        self.force_now = false;
        self.auto_now = false;
        self.allow_mass_once = false;
        self.free_retries = 0;
        self.debounce_until = None;
        self.conflicts.clear();
        self.info_written = None;
        self.learn_last_ok = 0;
        self.learn_failures = 0;
        self.learn_retry_at = 0;
        self.removed_with_data.clear();
        self.usage = None;
        self.official = None;
        self.usage_error = None;
        self.usage_retry_at = 0;

        match first {
            Some(e) => {
                log!("清除同步配置未完成: {e}");
                Err(e)
            }
            None => {
                log!("已清除本机同步配置");
                Ok(json!({ "ok": true }))
            }
        }
    }
}
