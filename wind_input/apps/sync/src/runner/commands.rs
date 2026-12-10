//! 密钥与存储相关的命令：凭据、测试连接、同步密钥（生成 / 导入 / 查看）、立即同步、设备列表、重置远端、
//! 清除已移除设备的学习数据、刷新空间占用。

use super::lan::same_key;
use super::*;
use learn_round::{Joined, LearnCtx};
use wind_sync::backend::{AccountState, BASE_MISSING, NOT_ACTIVATED};
use wind_sync::link::{self, LinkPayload};

/// `set_key` 在锁定态的拒绝原因（含出路）。
pub(crate) const SET_KEY_LOCKED: &str =
    "本机已在用同步库，请到「重置远端」里使用指定密钥，或先关闭文件同步";
/// `set_key` 在互联圈里未带 `confirm` 的拒绝原因；界面按文案里的 `confirm_leave_circle` 识别后弹确认。
pub(crate) const CONFIRM_LEAVE_CIRCLE: &str =
    "设置后本机会离开当前互联圈，请确认（confirm_leave_circle）";

/// 可选参数 `key`：用户指定的同步密钥，没给（缺省 / null / 空串）为 None；给了就必须通过弱密钥校验。
fn user_key_arg(args: &Value) -> Result<Option<Dek>, String> {
    let Some(s) = str_arg(args, "key").filter(|s| !s.trim().is_empty()) else {
        return Ok(None);
    };
    match Dek::from_user_key(s) {
        Ok(d) => Ok(Some(d)),
        // 用户输入的格式问题直接说清，不套「远端格式」的口径
        Err(wind_sync::crypto::CryptoError::Format(d)) => Err(d),
        Err(e) => Err(crypto_error(&e)),
    }
}

/// 换密钥前的密钥与它的 key_shared，供发布失败时回滚。
pub(super) struct PrevKey {
    pub(super) dek: Option<String>,
    shared: bool,
}

impl Runner {
    /// 以当前库与本机号构造学习数据上下文执行 `f`；没有库标识（未配置或无密钥）返回 None。
    pub(super) fn with_learn<T>(&self, f: impl FnOnce(&LearnCtx) -> T) -> Option<T> {
        let lib = learn_library(&self.settings, &self.secrets)?;
        let ctx = LearnCtx::new(
            &self.cfg.userdata_dir,
            &self.cfg.state_dir,
            &*self.cfg.link,
            &self.state.device,
            now_unix(),
            self.settings.content,
            &lib,
        );
        Some(f(&ctx))
    }

    /// 按 `how` 初始化当前库（按本机现持密钥）的学习数据私有状态。
    pub(super) fn learn_join(&self, how: Joined, b: &dyn Backend) -> Result<(), String> {
        let dek = self.dek()?;
        self.with_learn(|c| {
            let mut st = Default::default();
            learn_round::init_for_library(c, &mut st, how, b, &dek.files_key())
        })
        .unwrap_or(Ok(()))
        .map_err(|e| format!("初始化学习数据状态失败: {e}"))
    }

    /// 换了库、重建了学习数据状态之后：按当前库的私有状态重载上次成功时间并清掉失败退避，
    /// 新库的首轮学习数据同步不被旧库的节奏推迟。
    pub(super) fn reload_learn_clock(&mut self) {
        self.learn_last_ok = learn_library(&self.settings, &self.secrets).map_or(0, |lib| {
            learn_round::load_last_ok(&self.cfg.state_dir, &lib)
        });
        self.learn_failures = 0;
        self.learn_retry_at = 0;
    }

    /// 删除当前库的学习数据私有状态（建库 / 重置远端失败时撤销预写的状态）。
    pub(super) fn drop_learn_state(&self) {
        if let Some(lib) = learn_library(&self.settings, &self.secrets) {
            learn_round::drop_state(&self.cfg.state_dir, &lib);
        }
    }

    /// 由名册与学习通道重算「已移除但仍有学习数据」的设备（不含本机）。
    pub(super) fn refresh_removed(&mut self, b: &dyn Backend, roster: &[DeviceEntry]) {
        match learn_round::removed_devices_with_data(b, roster) {
            Ok(v) => {
                let me = self.state.device.clone();
                self.removed_with_data = v.into_iter().filter(|d| *d != me).collect();
            }
            Err(e) => log!("查询已移除设备失败: {}", sync_error(&e)),
        }
    }

    /// 用户处理完问题（改凭据 / 同步密钥）后：解除停止态、丢旧连接、稍后同步。
    pub(super) fn after_user_fix(&mut self) {
        self.clear_halt();
        self.save_state();
        self.kick();
    }

    /// 存储后端已配置且是本版本认识的类型。
    pub(super) fn backend_usable(&self) -> Result<(), String> {
        match &self.settings.backend {
            None => Err("尚未配置存储后端".into()),
            Some(wind_sync_ipc::Backend::Unknown) => Err(wind_sync_ipc::BACKEND_UNKNOWN.into()),
            Some(_) => Ok(()),
        }
    }

    pub(super) fn cmd_set_secret(&mut self, args: &Value) -> Result<Value, String> {
        // 未知存储类型：存和清都不做，凭据留给更新版本
        if self.settings.backend_unknown() {
            return Err(wind_sync_ipc::BACKEND_UNKNOWN.into());
        }
        match args.get("password") {
            Some(Value::String(p)) => {
                self.secrets.password = Some(p.clone());
                self.secrets.backend_id = backend_fingerprint(self.settings.backend.as_ref());
            }
            Some(Value::Null) => {
                self.secrets.password = None;
                self.secrets.backend_id = None;
            }
            _ => return Err("缺少参数 password（字符串；null 表示清除）".into()),
        }
        self.save_secrets()?;
        self.after_user_fix();
        Ok(json!({ "ok": true }))
    }

    /// 不经缓存、可带临时密码地建后端：测试连接与同步密钥命令都用它。
    pub(super) fn fresh_backend(&self, password: Option<&str>) -> Result<Box<dyn Backend>, String> {
        self.backend_usable()?;
        let pw = password
            .map(str::to_string)
            .or_else(|| self.secrets.password.clone())
            .ok_or("尚未保存存储凭据（密码或访问密钥）")?;
        self.factory.build(&self.settings, &pw)
    }

    pub(super) fn read_meta(b: &dyn Backend) -> Result<Option<Meta>, String> {
        match b
            .get(&manifest::meta_key())
            .map_err(|e| backend_error(&e))?
        {
            None => Ok(None),
            Some(raw) => Meta::from_json(&raw)
                .map(Some)
                .map_err(|e| crypto_error(&e)),
        }
    }

    /// 存储位置的可读文字（给「目录不存在」提示用）；只有 WebDAV 地址有意义。
    fn base_label(&self) -> String {
        match &self.settings.backend {
            Some(Target::Webdav { url, .. }) => wind_sync::net::webdav_effective_url(url),
            _ => String::new(),
        }
    }

    pub(super) fn cmd_test_connection(&mut self, args: &Value) -> Result<Value, String> {
        let b = self.fresh_backend(str_arg(args, "password"))?;
        // 存储目录不存在：默认只报告（界面询问用户），带 `create_base: true` 再来才创建
        if !b.base_exists().map_err(|e| backend_error(&e))? {
            if args.get("create_base").and_then(Value::as_bool) != Some(true) {
                return Err(format!("{BASE_MISSING}：{}", self.base_label()));
            }
            b.create_base().map_err(|e| {
                let why = backend_error(&e);
                if self.base_label().contains("jianguoyun.com") {
                    format!("无法创建目录：坚果云可能不允许在根下创建文件夹，请先在坚果云网页端建好同名文件夹后重试（{why}）")
                } else {
                    why
                }
            })?;
            log!("已创建存储目录：{}", self.base_label());
        }
        b.test_connection().map_err(|e| backend_error(&e))?;
        match b.account() {
            Ok(Some(a)) => {
                let not_activated = a.state == AccountState::NotActivated;
                let lib = library_id(self.settings.backend.as_ref());
                self.record_account(lib.as_deref(), a, now_unix());
                if not_activated {
                    return Err(NOT_ACTIVATED.into());
                }
            }
            Ok(None) => {}
            Err(e) => log!("取账号状态失败: {}", backend_error(&e)),
        }
        let meta = Self::read_meta(&*b)?;
        let joined = match (&meta, self.dek()) {
            (Some(m), Ok(d)) => m.verify(&d),
            _ => false,
        };
        if joined {
            self.mark_verified(library_id(self.settings.backend.as_ref()));
        } else {
            self.invalidate_verified();
        }
        Ok(json!({ "ok": true, "remote_initialized": meta.is_some(), "joined": joined }))
    }

    /// 本机先存下密钥（发布远端 meta 之前），返回旧值供回滚。保存失败则不改动。
    /// `shared`：这把密钥是否已与别的设备共用（见 [`Secrets::key_shared`]），与密钥一起落盘。
    pub(super) fn store_dek(&mut self, dek: &Dek, shared: bool) -> Result<PrevKey, String> {
        let prev = PrevKey {
            dek: self.secrets.dek.replace(dek.to_base64()),
            shared: std::mem::replace(&mut self.secrets.key_shared, shared),
        };
        if let Err(e) = self.save_secrets() {
            self.secrets.dek = prev.dek;
            self.secrets.key_shared = prev.shared;
            return Err(e);
        }
        Ok(prev)
    }

    /// 远端发布失败：把本机密钥（连同它的 key_shared）退回原值。
    pub(super) fn rollback_dek(&mut self, prev: PrevKey) {
        self.secrets.dek = prev.dek;
        self.secrets.key_shared = prev.shared;
        if let Err(e) = self.save_secrets() {
            log!("回滚本机同步密钥失败: {e}");
        }
    }

    /// DEK 变了说明换了同步库：旧的清单基线对新远端没有意义，重建（沿用设备号，回到单机组）。
    /// 密钥变了：只有初始化（`init`）直接确认身份，其余一律按加入处理、待确认；密钥没变则保持原有身份。
    pub(super) fn finish_adopt(&mut self, changed: bool, init: bool) {
        if changed {
            let device = self.state.device.clone();
            let source = self.state.id_source;
            self.state = SyncState::new(device.clone());
            self.state.id_source = source;
            self.state.group = device;
            self.state.identity_confirmed = init;
            self.info_written = None;
            self.removed_with_data.clear();
        }
        self.mark_verified(library_id(self.settings.backend.as_ref()));
        self.reload_learn_clock();
        self.after_user_fix();
        self.publish_info(false);
    }

    pub(super) fn adopt_dek(&mut self, dek: &Dek, init: bool) -> Result<(), String> {
        let prev = self.store_dek(dek, true)?;
        let changed = prev.dek.as_deref() != Some(dek.to_base64().as_str());
        self.finish_adopt(changed, init);
        Ok(())
    }

    /// 远端还没有同步库：生成同步密钥并建库，本机身份自动确认；远端已有则拒绝。
    /// `key`（可选）：用户指定的同步密钥，须通过弱密钥校验；没给就随机生成。
    pub(super) fn cmd_create_key(&mut self, args: &Value) -> Result<Value, String> {
        let given = user_key_arg(args)?;
        let b = self.fresh_backend(None)?;
        // 未开通的账号写入会被拒成「只读」，先给准确的提示
        if let Ok(Some(a)) = b.account()
            && a.state == AccountState::NotActivated
        {
            return Err(NOT_ACTIVATED.into());
        }
        if Self::read_meta(&*b)?.is_some() {
            return Err(sync_error(&SyncError::AlreadyInitialized));
        }
        // 之前无存储时已在本机生成过同步密钥（尚未绑定任何存储）：沿用它，不丢已配对设备
        // 指定了别的密钥则按换密钥处理
        let reuse = self.secrets.dek_backend_id.is_none()
            && self
                .dek()
                .is_ok_and(|d| given.as_ref().is_none_or(|g| same_key(g, &d)));
        let dek = match given {
            Some(g) => g,
            None if reuse => self.dek()?,
            None => Dek::generate(),
        };
        // 先存本机再发布：本机存不下就不建库，免得远端有库而用户没拿到密钥。
        // 建了库，密钥就是同步库的，别的设备凭它加入：算已共用
        let prev = self.store_dek(&dek, true)?;
        // 学习数据状态也先落盘：建库后若写不下，下一轮会被误判为重新加入
        if let Err(e) = self.learn_join(Joined::ResetByMe, &*b) {
            self.drop_learn_state();
            self.rollback_dek(prev);
            return Err(e);
        }
        let published = remote::init_remote_with(&*b, &dek).map_err(|e| sync_error(&e));
        // 已知局限：回读与此处复核之间仍有极小的并发创建窗口
        let verified = published.and_then(|_| match Self::read_meta(&*b)? {
            Some(m) if m.verify(&dek) => Ok(()),
            _ => Err(sync_error(&SyncError::AlreadyInitialized)),
        });
        if let Err(e) = verified {
            self.drop_learn_state();
            self.rollback_dek(prev);
            return Err(e);
        }
        let changed = reuse || prev.dek.as_deref() != Some(dek.to_base64().as_str());
        self.finish_adopt(changed, true);
        log!("已生成同步密钥");
        Ok(json!({ "ok": true, "key": dek.to_key_string() }))
    }

    /// 无存储时在本机生成同步密钥（只存机密，不碰远端）；已有则幂等返回，不重生成。
    pub(super) fn cmd_create_key_local(&mut self) -> Result<Value, String> {
        let dek = match self.dek() {
            Ok(d) => d,
            Err(_) if self.secrets.dek.is_none() => {
                let d = Dek::generate();
                self.store_dek(&d, false)?;
                log!("已在本机生成同步密钥（无存储）");
                d
            }
            Err(e) => return Err(e),
        };
        Ok(json!({ "device": self.state.device, "key_check": Meta::new(&dek).check }))
    }

    /// 本机直接设置用户指定的同步密钥（不碰远端、不建库）。
    /// 文件同步开着且有密钥（`locked`）拒绝；与现用相同什么都不写；在互联圈里（`circle`）要 `confirm: true`。
    pub(super) fn cmd_set_key(&mut self, args: &Value) -> Result<Value, String> {
        let dek = user_key_arg(args)?.ok_or("请填写同步密钥")?;
        if self.key_locked() {
            return Err(SET_KEY_LOCKED.into());
        }
        if self.dek().is_ok_and(|d| same_key(&d, &dek)) {
            return Ok(json!({ "ok": true, "same": true }));
        }
        let confirmed = args.get("confirm").and_then(Value::as_bool) == Some(true);
        if self.key_state() == "circle" && !confirmed {
            return Err(CONFIRM_LEAVE_CIRCLE.into());
        }
        self.switch_key(&dek)?;
        log!("已按用户指定设置同步密钥");
        self.save_state();
        self.reconcile_clip();
        Ok(json!({ "ok": true, "same": false, "key_check": Meta::new(&dek).check }))
    }

    /// 粘贴同步密钥加入已有同步库；身份待确认。
    pub(super) fn cmd_import_key(&mut self, args: &Value) -> Result<Value, String> {
        let key = str_arg(args, "key").unwrap_or_default();
        let b = self.fresh_backend(None)?;
        if Self::read_meta(&*b)?.is_none() {
            return Err(sync_error(&SyncError::NotInitialized));
        }
        let dek = remote::join_with_key(&*b, key).map_err(|e| sync_error(&e))?;
        self.adopt_dek(&dek, false)?;
        // 学习数据私有状态交给首轮 ensure_state 判定（届时身份已确认，可查远端本机贡献）
        Ok(json!({ "ok": true }))
    }

    /// 配置文本：当前存储设置 + 存储密码 + 同步密钥。
    pub(super) fn cmd_export_link(&self, args: &Value) -> Result<Value, String> {
        self.backend_usable()?;
        let backend = self.settings.backend.clone().ok_or("尚未配置存储后端")?;
        let dek = self
            .dek()
            .map_err(|_| "本机尚未加入加密同步，没有可导出的同步密钥".to_string())?;
        // 启动与改设置时已丢掉不属于当前存储的密码
        let password = self.secrets.password.clone().ok_or("尚未保存存储凭据")?;
        // 官方账号的令牌不进配置文本，导入端自己登录
        let secret = (!matches!(backend, Target::Official { .. })).then_some(password);
        if !self.joined() {
            return Err("同步密钥还没在当前存储上核对通过，请先测试连接或同步一次".into());
        }
        let pass = passphrase_arg(args)?;
        if pass.is_some_and(|p| p.chars().count() < link::MIN_PASSPHRASE_CHARS) {
            return Err(format!("口令至少 {} 个字符", link::MIN_PASSPHRASE_CHARS));
        }
        let p = LinkPayload {
            v: link::VERSION,
            backend,
            skip_cert_verify: self.settings.skip_cert_verify,
            secret,
            key: dek.to_key_string(),
        };
        Ok(json!({ "link": link::encode(&p, pass), "encrypted": pass.is_some() }))
    }

    /// 只解析、不连接：导入前给用户确认存储位置。默认不回密码与密钥；`reveal: true` 时解析成功的回执
    /// 另带 `secret`（存储密码，没有则空串）与 `key`（同步密钥），供界面逐步填充，只经本机管道，不进日志。
    /// 解析失败不走错误通道，回 `{error_code, error}`（`encrypted` 能判断时也带上），界面据码决定
    /// 是否显示口令框；参数错误才报错。
    pub(super) fn cmd_inspect_link(&self, args: &Value) -> Result<Value, String> {
        let raw = str_arg(args, "link").ok_or("缺少参数 link")?;
        let pass = passphrase_arg(args)?;
        let fail = |e: link::LinkError, encrypted: Option<bool>| {
            let mut v = json!({ "error_code": e.code(), "error": e.to_string() });
            if let Some(b) = encrypted {
                v["encrypted"] = b.into();
            }
            v
        };
        let encrypted = match link::is_encrypted(raw) {
            Ok(b) => b,
            Err(e) => return Ok(fail(e, None)),
        };
        let p = match link::decode(raw, pass) {
            Ok(p) => p,
            Err(e) => return Ok(fail(e, Some(encrypted))),
        };
        // 与导入同一套校验，确认框能提前看到「将被拒绝」
        let invalid = self.import_settings(&p).validate().err();
        let mut v = json!({
            "encrypted": encrypted,
            "backend": masked(&p.backend),
            "skip_cert_verify": p.skip_cert_verify,
        });
        if args.get("reveal").and_then(Value::as_bool) == Some(true) {
            v["secret"] = p.secret.clone().unwrap_or_default().into();
            v["key"] = p.key.clone().into();
        }
        if let Some(e) = invalid {
            v["error_code"] = "invalid_settings".into();
            v["error"] = e.into();
        }
        Ok(v)
    }

    /// 导入后的设置：沿用本机的间隔、设备名与内容开关，换掉存储与证书开关，启用。
    fn import_settings(&self, p: &LinkPayload) -> SyncSettings {
        let mut s = self.settings.clone();
        s.enabled = true;
        s.backend = Some(p.backend.clone());
        s.skip_cert_verify = p.skip_cert_verify;
        s.normalize();
        s
    }

    /// 导入配置文本：先连上配置文本里的存储并核对密钥，全部通过才写设置与机密；之后待确认身份。
    /// 已配置同步的设备导入等同于换存储 + 换密钥。
    pub(super) fn cmd_import_link(&mut self, args: &Value) -> Result<Value, String> {
        let raw = str_arg(args, "link").ok_or("缺少参数 link")?;
        let p = link::decode(raw, passphrase_arg(args)?).map_err(|e| e.to_string())?;
        let mut settings = self.import_settings(&p);
        settings.validate()?;
        let password = match &mut settings.backend {
            Some(t @ Target::Official { .. }) => {
                let (token, shown) = self.import_token(t)?;
                if let (Some(a), Target::Official { account, .. }) = (shown, &mut *t) {
                    *account = a;
                }
                token
            }
            _ => p.secret.clone().unwrap_or_default(),
        };
        let b = self.factory.build(&settings, &password)?;
        b.test_connection().map_err(|e| backend_error(&e))?;
        if Self::read_meta(&*b)?.is_none() {
            return Err(sync_error(&SyncError::NotInitialized));
        }
        let dek = remote::join_with_key(&*b, &p.key).map_err(|e| sync_error(&e))?;
        self.commit_import(settings, password, &dek)?;
        log!("已从配置文本导入同步配置");
        Ok(json!({ "ok": true, "settings": self.settings }))
    }

    /// 写设置文件与机密；机密存不下则恢复设置文件，本机保持导入前的样子。
    ///
    /// 两步之间进程崩溃会留下新设置 + 旧机密：启动时旧密码因存储指纹不符被丢弃、密钥未在新库核对，
    /// 相当于未加入，不泄露凭据，重导一次即可。`finish_adopt` 里记「已核对」失败只打日志，重启后重新核对。
    fn commit_import(
        &mut self,
        settings: SyncSettings,
        password: String,
        dek: &Dek,
    ) -> Result<(), String> {
        let file = self.cfg.settings_file.clone();
        let old_file = match std::fs::read(&file) {
            Ok(b) => Some(b),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(format!("读取同步设置 {} 失败: {e}", file.display())),
        };
        wind_sync_ipc::save_settings_file(&file, &settings)?;
        let old_secrets = self.secrets.clone();
        self.secrets.password = Some(password.clone());
        self.secrets.backend_id = backend_fingerprint(settings.backend.as_ref());
        let prev = self.secrets.dek.replace(dek.to_base64());
        self.secrets.key_shared = true;
        if let Err(e) = self.save_secrets() {
            self.secrets = old_secrets;
            let restored = match old_file {
                Some(b) => wind_sync_ipc::write_file_atomic(&file, &b),
                None => std::fs::remove_file(&file).map_err(|e| e.to_string()),
            };
            if let Err(r) = restored {
                log!("恢复同步设置失败: {r}");
            }
            return Err(e);
        }
        if backend_changed(self.settings.backend.as_ref(), settings.backend.as_ref()) {
            self.info_written = None;
        }
        self.settings = settings;
        // 令牌已落进机密：换下的旧令牌后台吊销，用掉的登录结果清空（别的账号的留着）
        if old_secrets.password.as_deref() != Some(password.as_str()) {
            login::revoke_if_official(
                &self.cfg.api_base,
                old_secrets.backend_id.as_deref(),
                old_secrets.password,
            );
        }
        if let Some(Target::Official { account_id, .. }) = &self.settings.backend
            && self
                .pending_login
                .as_ref()
                .is_some_and(|p| p.account_id == *account_id)
        {
            self.pending_login = None;
        }
        let changed = prev.as_deref() != Some(dek.to_base64().as_str());
        self.finish_adopt(changed, false);
        Ok(())
    }

    pub(super) fn cmd_export_key(&self) -> Result<Value, String> {
        let dek = self
            .dek()
            .map_err(|_| "本机尚未加入加密同步，没有可导出的同步密钥".to_string())?;
        Ok(json!({ "key": dek.to_key_string() }))
    }

    /// 立即同步。`{"auto": true}` 是宿主的自动触发（如手机键盘弹出）：排一轮但不强制、不解除停止态，
    /// 同步中或停止态时直接不排。退避期内的 auto 轮被跳过、不计轮次，回执里的票号要等下一轮跑完才兑现。
    ///
    /// 手动请求赶上进行中的强制轮或周期轮，并入那一轮；赶上 auto 轮则本轮后补一轮强制轮，
    /// 票号取补的那一轮（auto 轮被跳过时同样晚一轮兑现）。
    pub(super) fn cmd_sync_now(&mut self, args: &Value) -> Result<Value, String> {
        let auto = args.get("auto").and_then(Value::as_bool).unwrap_or(false);
        self.backend_usable()?;
        if !self.configured() {
            return Err("同步未启用或尚未配置存储后端".into());
        }
        if self.secrets.password.is_none() {
            return Err("尚未保存存储凭据".into());
        }
        if self.secrets.dek.is_none() {
            return Err("尚未生成或粘贴同步密钥".into());
        }
        if !self.state.identity_confirmed {
            return Err(IDENTITY_MSG.into());
        }
        if self.join_incomplete() {
            return Err(JOIN_INCOMPLETE.into());
        }
        let ticket = self.round_no + 1;
        if self.syncing {
            if auto {
                return Ok(json!({ "queued": false, "busy": true, "ticket": ticket }));
            }
            self.clear_halt_after_round = true;
            if self.round_auto {
                // auto 轮不强制：学习数据可能不交换、退避期会跳过，手动要的是一次真正的同步
                self.force_now = true;
                return Ok(json!({ "queued": true, "ticket": ticket + 1 }));
            }
            // 进行中的这一轮结束即算完成，不再另排一轮
            return Ok(json!({ "queued": false, "busy": true, "ticket": ticket }));
        }
        if auto {
            if self.state.retry.halted.is_some() {
                return Ok(json!({ "queued": false, "halted": true }));
            }
            self.auto_now = true;
            return Ok(json!({ "queued": true, "ticket": ticket }));
        }
        self.clear_halt();
        self.force_now = true;
        Ok(json!({ "queued": true, "ticket": ticket }))
    }

    /// 大批量删除护栏停止后，用户确认「这些删除是真的」：解除停止态，下一轮放行一次。
    pub(super) fn cmd_confirm_mass_delete(&mut self) -> Result<Value, String> {
        let pending = self.state.retry.halted.as_deref().is_some_and(|h| {
            h.contains(MASS_MARK) || h.starts_with(wind_sync::error::MASS_DELETION_PREFIX)
        });
        if !pending {
            return Err("当前没有等待确认的大批量删除".into());
        }
        self.state.retry.clear_halt();
        self.allow_mass_once = true;
        self.force_now = true;
        self.save_state();
        Ok(json!({ "queued": true }))
    }

    pub(super) fn cmd_list_devices(&mut self) -> Result<Value, String> {
        let dek = self.dek().map_err(|_| "本机尚未加入加密同步".to_string())?;
        let b = self.fresh_backend(None)?;
        // 名册与「已移除设备留在远端的学习数据」两路扫描互不相干，同时发，慢存储（WebDAV 网盘）上省一半时间
        let (list, learned) = std::thread::scope(|sc| {
            let learned = sc.spawn(|| wind_sync::learn::lane::learn_devices(&*b));
            let list = list_devices(&*b, &dek.devinfo_key());
            (list, learned.join())
        });
        let list = list.map_err(|e| sync_error(&e))?;
        match learned {
            Ok(Ok(devs)) => {
                let me = self.state.device.clone();
                self.removed_with_data = learn_round::removed_devices_in(&devs, &list)
                    .into_iter()
                    .filter(|d| *d != me)
                    .collect();
            }
            Ok(Err(e)) => log!("查询已移除设备失败: {}", sync_error(&e)),
            Err(_) => log!("查询已移除设备失败: 扫描线程异常退出"),
        }
        let before = self.state.group_name_at;
        adopt_group_name(&mut self.state, &list);
        if self.state.group_name_at != before {
            self.save_state();
        }
        let devices: Vec<Value> = list
            .iter()
            .map(|(id, info)| {
                // 未确认身份时名册里同号的条目是别人的
                let is_self = *id == self.state.device && self.state.identity_confirmed;
                match info {
                    Ok(i) => json!({
                        "id": id, "name": i.name, "platform": i.platform,
                        "app_version": i.app_version, "caps": i.caps,
                        // 远端格式级别低于本机：该设备需要更新（docs/design/sync-format-compat.md）
                        "level": i.level,
                        "outdated": i.level < wind_sync::crypto::FORMAT_LEVEL,
                        // 名册按小时刷新，本机以最近一次成功同步为准
                        "last_seen": if is_self {
                            i.last_seen.max(self.state.last_ok.unwrap_or(0))
                        } else {
                            i.last_seen
                        },
                        "is_self": is_self, "removable": *id != self.state.device,
                        "readable": true,
                        "group": i.group,
                        "group_name": wind_sync::devices::group_name_of(&list, &i.group)
                            .unwrap_or_default(),
                    }),
                    Err(_) => json!({
                        "id": id, "name": "", "platform": "", "app_version": "",
                        "caps": [], "last_seen": 0, "is_self": is_self, "removable": *id != self.state.device, "readable": false,
                        "group": "", "group_name": "",
                    }),
                }
            })
            .collect();
        Ok(json!({ "devices": devices }))
    }

    /// 删除某设备在远端的清单与设备信息（学习数据保留、继续计入）。它若仍在运行，下次同步会重新出现。
    pub(super) fn cmd_remove_device(&mut self, args: &Value) -> Result<Value, String> {
        if args.get("confirm").and_then(Value::as_bool) != Some(true) {
            return Err("移除设备须明确确认（confirm=true）".into());
        }
        let dev = str_arg(args, "dev")
            .filter(|d| !d.is_empty())
            .ok_or("缺少参数 dev")?;
        if dev == self.state.device {
            return Err("不能移除本机".into());
        }
        let b = self.fresh_backend(None)?;
        let removed = remove_device(&*b, dev).map_err(|e| sync_error(&e))?;
        log!("已移除设备 {dev}（{removed} 个对象）");
        if let Ok(dek) = self.dek() {
            match list_devices(&*b, &dek.devinfo_key()) {
                Ok(roster) => self.refresh_removed(&*b, &roster),
                Err(e) => log!("查询设备名册失败: {}", sync_error(&e)),
            }
        }
        Ok(json!({ "ok": true, "removed": removed }))
    }

    /// 清空远端后以本机为准重新上传。需 `confirm: true`；生成新的同步密钥（或用 `key` 指定的）并回执，其他设备须用新密钥重新加入。
    pub(super) fn cmd_reset_remote(&mut self, args: &Value) -> Result<Value, String> {
        if args.get("confirm").and_then(Value::as_bool) != Some(true) {
            return Err("重置远端会清空其中全部同步数据，须明确确认（confirm=true）".into());
        }
        let dek = user_key_arg(args)?.unwrap_or_else(Dek::generate);
        let b = self.fresh_backend(None)?;
        // 新密钥进了同步库：其他设备凭它重新加入，算已共用
        let prev = self.store_dek(&dek, true)?;
        if let Err(e) = self.learn_join(Joined::ResetByMe, &*b) {
            self.drop_learn_state();
            self.rollback_dek(prev);
            return Err(e);
        }
        if let Err(e) = remote::reset_remote_with(&*b, &dek) {
            self.drop_learn_state();
            self.rollback_dek(prev);
            return Err(sync_error(&e));
        }
        // 远端已空：旧基线作废，所有本地文件当作新增上传；本机就是新库的首台设备
        let mut fresh = SyncState::new(self.state.device.clone());
        fresh.id_source = self.state.id_source;
        fresh.group = group_of(&self.state).to_string();
        fresh.group_name = std::mem::take(&mut self.state.group_name);
        fresh.group_name_at = self.state.group_name_at;
        fresh.identity_confirmed = true;
        self.state = fresh;
        self.info_written = None;
        self.removed_with_data.clear();
        self.mark_verified(library_id(self.settings.backend.as_ref()));
        self.reload_learn_clock();
        self.after_user_fix();
        self.publish_info(false);
        log!("远端已重置");
        Ok(json!({ "ok": true, "key": dek.to_key_string() }))
    }

    /// 清除已移除设备在远端的学习数据，各设备次数随之减去它那部分。只允许不在名册里的设备。
    pub(super) fn cmd_purge_device(&mut self, args: &Value) -> Result<Value, String> {
        let dev = str_arg(args, "device")
            .filter(|d| !d.is_empty())
            .ok_or("缺少参数 device")?;
        if dev == self.state.device {
            return Err("不能清除本机的学习数据".into());
        }
        let (dek, b) = self.identity_ctx()?;
        let roster = list_devices(&*b, &dek.devinfo_key()).map_err(|e| sync_error(&e))?;
        if roster.iter().any(|(d, _)| d == dev) {
            return Err(format!("设备 {dev} 仍在名册里，须先移除"));
        }
        let n = match self.with_learn(|c| learn_round::purge_peer(c, &*b, dev)) {
            Some(r) => r?,
            None => wind_sync::learn::lane::purge_device(&*b, dev).map_err(|e| sync_error(&e))?,
        };
        self.refresh_removed(&*b, &roster);
        // 尽快跑一轮学习数据，把它的贡献从本地合计里去掉
        self.learn_last_ok = 0;
        self.kick();
        log!("已清除设备 {dev} 的学习数据（{n} 个对象）");
        Ok(json!({ "ok": true, "removed": n }))
    }

    /// 立即在后台重算空间占用，结果经 `Input::UsageDone` 回主循环；统计中再点回 `busy`。
    pub(super) fn cmd_refresh_usage(&mut self) -> Result<Value, String> {
        if self.usage_busy {
            return Ok(json!({ "queued": false, "busy": true }));
        }
        self.backend_usable()?;
        if !self.configured() {
            return Err("同步未启用或尚未配置存储后端".into());
        }
        let lib = learn_library(&self.settings, &self.secrets)
            .ok_or("本机尚未加入加密同步".to_string())?;
        let dek = self.dek()?;
        let password = self.secrets.password.clone().ok_or("尚未保存存储凭据")?;
        let (factory, settings) = (self.factory.clone(), self.settings.clone());
        let official = matches!(
            settings.backend,
            Some(wind_sync_ipc::Backend::Official { .. })
        );
        let cancel = self.cancel.clone();
        let reply = UsageReply(Some((
            self.tx.clone(),
            lib,
            library_id(settings.backend.as_ref()),
        )));
        std::thread::Builder::new()
            .name("sync-usage".into())
            .spawn(move || {
                let stop = || cancel.load(Ordering::SeqCst);
                let r = factory.build(&settings, &password).and_then(|b| {
                    // 官方同步用服务端口径，不遍历同步根；账号状态一并带回，外层用量随之更新
                    if official {
                        match b.account().map_err(|e| backend_error(&e))? {
                            Some(a) => Ok(UsageResult::Account(a)),
                            None => Err("服务端没有返回用量".into()),
                        }
                    } else {
                        crate::usage::measure(&*b, &dek, &stop).map(UsageResult::Measured)
                    }
                });
                reply.send(r);
            })
            .map_err(|e| format!("无法启动统计线程: {e}"))?;
        self.usage_busy = true;
        Ok(json!({ "queued": true }))
    }
}

/// 地址里内嵌的 `user:pass@` 遮成 `***@`（预览不回显密码）。
fn masked(b: &wind_sync_ipc::Backend) -> wind_sync_ipc::Backend {
    fn mask(url: &str) -> String {
        let Some((scheme, rest)) = url.split_once("://") else {
            return url.to_string();
        };
        let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
        match rest[..end].rfind('@') {
            Some(at) => format!("{scheme}://***{}", &rest[at..]),
            None => url.to_string(),
        }
    }
    let mut b = b.clone();
    match &mut b {
        wind_sync_ipc::Backend::Webdav { url, .. } => *url = mask(url),
        wind_sync_ipc::Backend::S3 { endpoint, .. } => *endpoint = mask(endpoint),
        wind_sync_ipc::Backend::Official { .. } | wind_sync_ipc::Backend::Unknown => {}
    }
    b
}

/// 口令参数：缺省或 null 为不加口令，全空白同样视为不加；不是字符串报错（免得界面以为加了口令）。
fn passphrase_arg(args: &Value) -> Result<Option<&str>, String> {
    match args.get("passphrase") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(link::passphrase_of(Some(s))),
        Some(_) => Err("参数 passphrase 须为字符串".into()),
    }
}

/// 统计线程异常退出时的错误文案。
pub(super) const USAGE_ABORTED: &str = "统计异常中止";

/// 手动统计的结果：遍历同步根得出的占用，或官方同步的账号状态。
#[derive(Debug)]
pub enum UsageResult {
    Measured(wind_sync_ipc::Usage),
    Account(wind_sync::AccountStatus),
}

/// 手动统计完成：统计时的库（学习库键、存储库号）与结果。
#[derive(Debug)]
pub struct UsageDone {
    pub lib: String,
    pub library_id: Option<String>,
    pub result: Result<UsageResult, String>,
}

/// 手动统计的回执：线程 panic 展开时也回一条失败，主循环才会清掉「统计中」。
struct UsageReply(Option<(Sender<Input>, String, Option<String>)>);

impl UsageReply {
    fn send(mut self, result: Result<UsageResult, String>) {
        if let Some((tx, lib, library_id)) = self.0.take() {
            let _ = tx.send(Input::UsageDone(Box::new(UsageDone {
                lib,
                library_id,
                result,
            })));
        }
    }
}

impl Drop for UsageReply {
    fn drop(&mut self) {
        if let Some((tx, lib, library_id)) = self.0.take() {
            let _ = tx.send(Input::UsageDone(Box::new(UsageDone {
                lib,
                library_id,
                result: Err(USAGE_ABORTED.into()),
            })));
        }
    }
}
