//! 局域网剪贴板与配对：引擎启停、配对窗口、加入（设计 docs/design/sync-clipboard.md §3.2、§5.3）。

use super::*;
use crate::clip::image_cache::{self, ImageCache};
use crate::clip::image_share::ImageShare;
use crate::clip::pairing;
use wind_lan::pair::PairGrant;
use wind_lan::{BrowseFilter, Discovery};

/// 图片缓存在同步状态目录下的子目录名。
pub(super) const CLIP_IMAGE_DIR: &str = "clip-images";

/// 多久没人查设备列表就停止浏览配对服务（到点由主循环停，不等下一条输入）。设置页开着时至少每 8 秒查一次。
pub(super) const PAIR_SCAN_IDLE: Duration = Duration::from_secs(30);

/// 剩余秒数，向上取整（刚打开报 300 而非 299）。
fn secs_up(d: Duration) -> u64 {
    d.as_millis().div_ceil(1000) as u64
}

/// 加入方对配对服务的浏览。
pub(super) struct PairScan {
    disc: Box<dyn Discovery + Send>,
    table: PeerTable,
    pub(super) used: Instant,
}

impl Drop for PairScan {
    fn drop(&mut self) {
        self.disc.stop();
    }
}

impl Runner {
    /// 接上局域网能力（桌面同步进程启动时；测试给假网络），随即按设置启停引擎。
    pub fn set_lan(&mut self, env: LanEnv) {
        self.lan = Some(env);
        // 上次进程留下的缓存文件在这里清掉（密钥已随进程消失，本就读不出）
        self.clip_images();
        self.reconcile_clip();
    }

    /// 跨引擎重建保留的图片状态，每个 Runner（每进程）建一次：缓存目录只在这时清空，
    /// 引擎停掉再建（移动端键盘收起又弹出）不清不删，收到的预告与「仅局域网」提示也都留着。
    fn clip_images(&mut self) -> &Arc<ImageShare> {
        let dir = self.cfg.state_dir.join(CLIP_IMAGE_DIR);
        self.clip_images.get_or_insert_with(|| {
            // 本机状态目录（不在用户目录、不进同步范围）；文件加密，见 ImageCache
            ImageShare::new(Some(ImageCache::new(
                dir,
                image_cache::DEFAULT_MAX_TOTAL,
                image_cache::DEFAULT_TTL,
            )))
        })
    }

    /// 暂停 / 恢复剪贴板引擎（移动端在启动时先暂停，键盘显示期间再经 [`Input::ClipActive`] 恢复）。
    pub fn set_clip_paused(&mut self, paused: bool) {
        self.clip_paused = paused;
        self.reconcile_clip();
    }

    /// 引擎应在运行 = 有局域网能力、未暂停、开了同步剪贴板、持有同步密钥。设备号或密钥变了就重建；
    /// 首次建起时把设备号落盘（无存储时也一样）。
    pub(super) fn reconcile_clip(&mut self) {
        let want = match (&self.lan, &self.secrets.dek) {
            (Some(_), Some(dek))
                if self.settings.clip.enabled && (!self.clip_paused || self.share_active) =>
            {
                Some((self.state.device.clone(), dek.clone()))
            }
            _ => None,
        };
        // 关掉开关或没了密钥：待补发的复制一并清掉；换了密钥（另一个互通圈）或设备号（旧号的条目对端会拒收）也不再发旧的
        let key_changed = matches!((&self.clip_key, &want), (Some(a), Some(b)) if a != b);
        if !self.settings.clip.text_active() || self.secrets.dek.is_none() || key_changed {
            self.clip_backlog.clear();
        }
        if want != self.clip_key {
            if self.clip.take().is_some() {
                log!("剪贴板同步已停止");
            }
            self.stop_clip_watch();
            self.clip_key = None;
            if let (Some((dev, b64)), Some(env)) = (want, self.lan.clone()) {
                match Dek::from_base64(&b64) {
                    Ok(dek) => {
                        let writer = self.start_clip_watch(&env);
                        let mut engine = ClipEngine::build(
                            dev.clone(),
                            &dek,
                            capped_clip(self.settings.clip.clone(), env.image_cap_mb),
                            (env.discovery)(),
                            self.cfg.link.clone(),
                            writer,
                            Some(self.clip_backlog.clone()),
                            crate::clip::engine::HANDSHAKE_DEADLINE,
                        );
                        engine.set_image_share(self.clip_images().clone());
                        engine.set_transfer(env.receive_dir.clone(), env.transfer_log.clone());
                        engine.set_space_copies(env.space_copies);
                        self.clip = Some(engine);
                        self.clip_key = Some((dev, b64));
                        if !std::mem::replace(&mut self.clip_state_saved, true) {
                            self.save_state();
                        }
                    }
                    Err(e) => log!("同步密钥无法解析，剪贴板同步未启动: {}", crypto_error(&e)),
                }
            }
        } else if let Some(e) = &mut self.clip {
            let cap = self.lan.as_ref().and_then(|l| l.image_cap_mb);
            e.set_settings(capped_clip(self.settings.clip.clone(), cap));
            if let Some(w) = &self.clip_watch {
                w.set_images(self.settings.clip.images);
            }
        }
        self.expire_lan(Instant::now());
    }

    /// 主循环最晚该在何时醒来处理局域网的到期事项（配对服务浏览的空闲时限）；没有为 None。
    pub(super) fn lan_wake(&self) -> Option<Instant> {
        self.pair_scan.as_ref().map(|s| s.used + PAIR_SCAN_IDLE)
    }

    /// 到期的局域网事项：空闲过久的配对服务浏览停掉（mDNS 守护线程随之退出）。
    pub(super) fn expire_lan(&mut self, now: Instant) {
        if self.lan_wake().is_some_and(|t| t <= now) {
            self.pair_scan = None;
        }
    }

    /// 起系统剪贴板监听，回引擎该用的写入端。本机剪贴板不可用时只记一次日志，
    /// 引擎照常运行（只收不发）。
    fn start_clip_watch(&mut self, env: &LanEnv) -> Arc<dyn crate::clip::ClipWriter> {
        let Some(factory) = &env.watcher else {
            return env.writer.clone();
        };
        match SharedWatcher::start(factory(), self.tx.clone(), self.settings.clip.images) {
            Ok(w) => {
                self.clip_watch = Some(w.clone());
                w
            }
            Err(e) => {
                if !std::mem::replace(&mut self.clip_watch_noted, true) {
                    log!("{e}；剪贴板同步只收不发");
                }
                env.writer.clone()
            }
        }
    }

    /// 本机复制而引擎没在运行：移动端键盘收起（暂停）时照样排进待补发队列（过发送过滤，密码管理器
    /// 标记的不排），引擎下次启动、发现到同圈设备时发出。开关关着、没有密钥或没有局域网能力时丢弃。
    pub(super) fn queue_paused_copy(&mut self, text: &str, flags: CopyFlags) {
        if self.clip_paused
            && self.lan.is_some()
            && self.secrets.dek.is_some()
            && self.settings.clip.text_active()
            && self
                .clip_backlog
                .queue_local(&self.state.device, text, flags, Instant::now())
        {
            log!("引擎暂停中，复制（{} 字节）已排队待发", text.len());
        }
    }

    pub(super) fn stop_clip_watch(&mut self) {
        if let Some(w) = self.clip_watch.take() {
            w.stop();
        }
    }

    /// 用户点选了同步来的图片：另起线程取原图、写剪贴板，完了再回执（取图要几秒，不占主循环）。
    pub(super) fn fetch_clip_image(&mut self, cmd: u64, args: &Value) {
        let link = self.cfg.link.clone();
        let id = str_arg(args, "id").unwrap_or_default().to_string();
        let Some(f) = self.clip.as_ref().map(|e| e.image_fetcher()) else {
            link.send(FromSync::command_reply(
                cmd,
                Err("剪贴板同步没有运行".into()),
            ));
            return;
        };
        let spawned = std::thread::Builder::new()
            .name("sync-clip-fetch".into())
            .spawn(move || {
                let r = f.fetch(&id).map(|n| json!({ "ok": true, "size": n }));
                link.send(FromSync::command_reply(cmd, r));
            });
        if spawned.is_err() {
            self.cfg.link.send(FromSync::command_reply(
                cmd,
                Err("取图片的线程没能启动".into()),
            ));
        }
    }

    /// 互传的接受 / 拒绝 / 取消 / 发送（开关 `any-file` 打开时）：在工作线程里做完再回执。
    pub(super) fn transfer_command(&mut self, cmd: u64, op: Op, args: &Value) {
        let link = self.cfg.link.clone();
        let Some(s) = self.clip.as_ref().map(|e| e.sender()) else {
            link.send(FromSync::command_reply(
                cmd,
                Err("剪贴板同步没有运行".into()),
            ));
            return;
        };
        let id = str_arg(args, "id").unwrap_or_default().to_string();
        let peer = str_arg(args, "peer").unwrap_or_default().to_string();
        let path = str_arg(args, "path").unwrap_or_default().to_string();
        let ok = |r: Result<(), String>| r.map(|()| json!({ "ok": true }));
        let spawned = std::thread::Builder::new()
            .name("sync-transfer-cmd".into())
            .spawn(move || {
                let r = match op {
                    Op::TransferAccept => ok(s.transfer_accept(&id)),
                    Op::TransferReject => ok(s.transfer_reject(&id)),
                    Op::TransferCancel => ok(s.transfer_cancel(&id)),
                    _ => send_file_by_path(&s, &peer, &path).map(|id| json!({ "id": id })),
                };
                link.send(FromSync::command_reply(cmd, r));
            });
        if spawned.is_err() {
            self.cfg.link.send(FromSync::command_reply(
                cmd,
                Err("传输操作的线程没能启动".into()),
            ));
        }
    }

    /// 传输记录，最近在前；引擎没在跑时直接读记录文件。
    pub(super) fn cmd_transfer_list(&mut self) -> Result<Value, String> {
        let list = match (
            &self.clip,
            self.lan.as_ref().and_then(|l| l.transfer_log.clone()),
        ) {
            (Some(e), _) => e.sender().transfer_list(),
            (None, Some(p)) => {
                crate::transfer::record::TransferLog::shared(p).list(crate::clip::engine::now_ms())
            }
            (None, None) => Vec::new(),
        };
        serde_json::to_value(list).map_err(|e| e.to_string())
    }

    /// 清除已结束的传输记录（保留待确认与进行中的）；引擎没在跑时直接改记录文件。回 `{removed}`。
    pub(super) fn cmd_transfer_clear(&mut self) -> Result<Value, String> {
        let n = match (
            &self.clip,
            self.lan.as_ref().and_then(|l| l.transfer_log.clone()),
        ) {
            (Some(e), _) => e.sender().transfer_clear()?,
            (None, Some(p)) => crate::transfer::record::TransferLog::shared(p)
                .clear_ended(crate::clip::engine::now_ms())
                .map_err(|e| format!("清除传输记录失败: {e}"))?,
            (None, None) => 0,
        };
        Ok(json!({ "removed": n }))
    }

    fn lan_env(&self) -> Result<&LanEnv, String> {
        self.lan
            .as_ref()
            .ok_or_else(|| "本机不支持局域网配对".into())
    }

    /// 打开配对窗口（同时只开一个，再开即换新码）。文件同步开着也能开：加入方只拿到密钥，拿不到存储凭据。
    pub(super) fn cmd_pair_open(&mut self) -> Result<Value, String> {
        let env = self.lan_env()?.clone();
        let dek = self.secrets.dek.clone().ok_or("本机还没有同步密钥")?;
        let key_check = Meta::new(&Dek::from_base64(&dek).map_err(|e| crypto_error(&e))?).check;
        let tx = self.tx.clone();
        self.pair_window = None;
        let w = PairWindow::open(
            &self.state.device,
            dek,
            (env.discovery)(),
            env.clock.clone(),
            Box::new(move || {
                let _ = tx.send(Input::PairGranted { key_check });
            }),
        )?;
        let r = json!({ "code": w.code, "expires_in": secs_up(w.expires_in()) });
        self.pair_window = Some(w);
        Ok(r)
    }

    pub(super) fn cmd_pair_close(&mut self) -> Result<Value, String> {
        if let Some(w) = &self.pair_window {
            w.close();
        }
        Ok(json!({ "ok": true }))
    }

    /// 开始（或续上）浏览配对服务。
    fn pair_scan(&mut self) -> Result<&PairScan, String> {
        if self.pair_scan.is_none() {
            let mut disc = (self.lan_env()?.discovery)();
            let rx = disc
                .browse(BrowseFilter { own_tag: None })
                .map_err(|e| format!("浏览局域网设备失败: {e}"))?;
            self.pair_scan = Some(PairScan {
                disc,
                table: PeerTable::follow(rx),
                used: Instant::now(),
            });
        }
        let s = self.pair_scan.as_mut().expect("刚建好");
        s.used = Instant::now();
        Ok(s)
    }

    pub(super) fn cmd_clip_peers(&mut self) -> Result<Value, String> {
        let peers: Vec<Value> = self
            .clip
            .as_ref()
            .map(|e| e.peer_states())
            .unwrap_or_default()
            .into_iter()
            .map(|(dev, p)| {
                json!({
                    "dev": dev,
                    "key": p.key,
                    "text": p.text,
                    "files": p.files,
                    "compat": p.compat,
                })
            })
            .collect();
        let id_conflict = self.clip.as_ref().is_some_and(|e| e.id_conflict());
        let pairing: Vec<Value> = self
            .pair_scan()?
            .table
            .pairing()
            .into_iter()
            .map(|p| json!({ "dev": p.dev }))
            .collect();
        let window = self.pair_window.as_ref().map(|w| {
            let (state, left) = w.state();
            json!({
                "state": state.name(),
                "attempts_left": left,
                "expires_in": secs_up(w.expires_in()),
            })
        });
        Ok(json!({
            "peers": peers,
            "pairing": pairing,
            "window": window,
            "id_conflict": id_conflict,
        }))
    }

    /// 凭配对码从 `peer`（`clip_peers` 里的配对设备）取得同步密钥。握手在工作线程里做（对方慢或恶意时
    /// 至多 [`pairing::JOIN_DEADLINE`]），不占主循环；完了经 [`Input::PairJoined`] 回到
    /// [`Runner::finish_pair_join`] 落地并回执。
    pub(super) fn start_pair_join(&mut self, cmd: u64, args: &Value) {
        let r = self
            .pair_join_target(args)
            .and_then(|(table, peer, code, fresh)| {
                let tx = self.tx.clone();
                std::thread::Builder::new()
                    .name("sync-pair-join".into())
                    .spawn(move || {
                        let r = find_pairing(&table, &peer, fresh)
                            .and_then(|addr| pairing::join(addr, &code));
                        let _ = tx.send(Input::PairJoined {
                            cmd,
                            result: Box::new(r),
                        });
                    })
                    .map_err(|e| format!("配对线程没能启动: {e}"))
            });
        match r {
            Ok(_) => self.pair_joining = true,
            Err(e) => self.cfg.link.send(FromSync::command_reply(cmd, Err(e))),
        }
    }

    /// 回（配对服务设备表、对方设备号、码、浏览是否刚起）。查找放到工作线程：浏览刚起时要等一会儿。
    /// 文件同步开着也放行：对方若是同一把密钥就无需配对，拿到授权后在 [`Self::adopt_grant`] 里判。
    fn pair_join_target(
        &mut self,
        args: &Value,
    ) -> Result<(PeerTable, String, String, bool), String> {
        if self.syncing || self.usage_busy {
            return Err(BUSY_MSG.into());
        }
        if self.pair_joining {
            return Err("正在加入，请稍候".into());
        }
        let code = str_arg(args, "code").unwrap_or_default().trim().to_string();
        let peer = str_arg(args, "peer").unwrap_or_default().to_string();
        if !pairing::valid_code(&code) {
            return Err("配对码应为 6 位数字".into());
        }
        self.cleared = false;
        let fresh = self.pair_scan.is_none();
        let table = self.pair_scan()?.table.clone();
        Ok((table, peer, code, fresh))
    }

    /// 配对握手结束：拿到授权就落地，然后先报状态再回执。
    pub(super) fn finish_pair_join(&mut self, cmd: u64, r: Result<PairGrant, String>) {
        self.pair_joining = false;
        let r = r.and_then(|g| self.adopt_grant(g));
        self.report();
        self.cfg.link.send(FromSync::command_reply(cmd, r));
    }

    /// 采用配对拿到的密钥（设计 sync-clipboard.md §3.2 的操作表）：
    /// - 对方与本机本就是同一把（任何状态）：回 `already_shared`，什么都不写。
    /// - 本机锁定（文件同步开着、有密钥）：密钥属于同步库，不能换，拒绝。
    /// - 其余（没有密钥、自由、在别的圈里）：换成对方的密钥，记为已共用；离开原来的圈由界面先确认。
    ///
    /// 发码端设备号与本机相同（同型号设备撞号）时本机改用带随机后缀的新号，
    /// 否则两台设备互相把对方的内容当成自己的。
    /// 换成另一把密钥并记为已共用：之前在某个存储上的核对结论不再适用，与密钥一并写入（失败则原样不动）。
    /// 配对「加入」与 `set_key` 共用。
    pub(super) fn switch_key(&mut self, dek: &Dek) -> Result<(), String> {
        let prev_bound = self.secrets.dek_backend_id.take();
        if let Err(e) = self.store_dek(dek, true) {
            self.secrets.dek_backend_id = prev_bound;
            return Err(e);
        }
        Ok(())
    }

    fn adopt_grant(&mut self, grant: PairGrant) -> Result<Value, String> {
        let dek = Dek::from_base64(&grant.dek_b64).map_err(|e| crypto_error(&e))?;
        let own = self.secrets.dek.as_deref().map(Dek::from_base64);
        if let Some(Ok(own)) = &own
            && same_key(own, &dek)
        {
            log!("与 {} 已是同一把同步密钥，无需配对", grant.host_device);
            self.pair_scan = None;
            return Ok(json!({
                "ok": true,
                "already_shared": true,
                "host_device": grant.host_device,
                "device": self.state.device,
                "renamed": false,
            }));
        }
        if self.key_locked() {
            return Err(OTHER_KEY_ADVICE.into());
        }
        if grant.host_device == self.state.device && self.settings.files_enabled() {
            return Err(format!(
                "本机设备号与对方相同（{}），请先在设备列表里给本机改名再加入",
                self.state.device
            ));
        }
        self.switch_key(&dek)?;
        log!("已凭配对码从 {} 取得同步密钥", grant.host_device);
        let renamed = grant.host_device == self.state.device;
        if renamed {
            let old = std::mem::take(&mut self.state.device);
            self.state.device = distinct_id(&old);
            if self.state.group == old {
                self.state.group = self.state.device.clone();
            }
            log!("本机设备号与发码端相同，改用 {}", self.state.device);
        }
        self.pair_scan = None;
        // 设备号随状态落盘；引擎按新密钥启动
        self.save_state();
        self.reconcile_clip();
        Ok(json!({
            "ok": true,
            "host_device": grant.host_device,
            "device": self.state.device,
            "renamed": renamed,
            "key_check": Meta::new(&dek).check,
        }))
    }
}

/// 本机锁定（文件同步开着）、对方是另一把密钥时的拒绝原因。
pub(crate) const OTHER_KEY_ADVICE: &str = "这台设备的文件同步正在使用另一把同步密钥，不能被配对码换掉。要让两台设备互通，可在「添加设备」的那台设备上导入本机的配置文本（它的存储设置也会一并换成本机的）；或先在本机关闭文件同步再加入（本机会离开原来的同步库）。";

/// 加入时浏览刚起，等对方的配对服务出现的上限。
const PAIR_PEER_WAIT: Duration = Duration::from_secs(3);

/// 两把密钥是否相同：常量时间比较（逐字节异或累计，不因前缀相同而提早返回）。
pub(super) fn same_key(a: &Dek, b: &Dek) -> bool {
    // 比派生出的局域网子密钥（与 DEK 一一对应），不碰 DEK 原文
    let (a, b) = (a.lan_psk(), b.lan_psk());
    a.expose()
        .iter()
        .zip(b.expose())
        .fold(0u8, |acc, (x, y)| acc | (x ^ y))
        == 0
}

/// 在配对服务表里找 `peer`；浏览刚起（`fresh`）时至多等 [`PAIR_PEER_WAIT`]。
fn find_pairing(
    table: &PeerTable,
    peer: &str,
    fresh: bool,
) -> Result<std::net::SocketAddr, String> {
    let end = Instant::now()
        + if fresh {
            PAIR_PEER_WAIT
        } else {
            Duration::ZERO
        };
    loop {
        if let Some(p) = table.pairing().into_iter().find(|p| p.dev == peer) {
            return Ok(p.addr);
        }
        if Instant::now() >= end {
            return Err("没找到该设备，请确认对方已打开配对窗口".into());
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// 撞号时的新设备号：原号加 2–99 的随机后缀，短而可读。
fn distinct_id(base: &str) -> String {
    let mut b = [0u8; 1];
    let n = if getrandom::getrandom(&mut b).is_ok() {
        2 + u32::from(b[0]) % 98
    } else {
        2
    };
    wind_sync::ids::with_suffix(base, n)
}

/// 按路径发送文件给 `peer`（实例号或设备号），回传输 id。
fn send_file_by_path(
    s: &crate::clip::ClipSender,
    peer: &str,
    path: &str,
) -> Result<String, String> {
    use crate::clip::{FileSource, SendError, SendWhat};
    let p = std::path::PathBuf::from(path);
    if path.is_empty() || !p.is_absolute() {
        return Err("文件路径须为绝对路径".into());
    }
    let target = s.resolve_peer(peer).ok_or("对方设备不在线")?;
    let name = p
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    s.send_to_id(
        &target,
        SendWhat::File {
            source: FileSource::Path(p),
            name,
        },
    )
    .map_err(|e| match e {
        SendError::NoPeer | SendError::Offline => "对方设备不在线".to_string(),
        SendError::TooLarge { max_mb } => format!("文件超过上限 {max_mb} MB"),
        SendError::TooLong { max_kb } => format!("内容超过上限 {max_kb} KB"),
        SendError::Disabled => "剪贴板同步或互传文件功能没有开启".into(),
        SendError::FilesOff => "文件互传已关闭".into(),
        SendError::NotRunning => "剪贴板同步没有运行".into(),
        SendError::Empty => "文件是空的".into(),
        SendError::PeerNoFiles => "对方未开启文件互传".into(),
        SendError::PeerIncompatible => "对方版本不兼容，请升级清风输入法".into(),
        SendError::Failed => "发送失败（文件打不开、对方拒收或连接失败）".into(),
    })
}

/// 交给引擎的剪贴板设置：单张上限不超过环境的封顶（手机）。
pub(crate) fn capped_clip(
    mut c: wind_sync_ipc::ClipSettings,
    cap_mb: Option<u32>,
) -> wind_sync_ipc::ClipSettings {
    if let Some(cap) = cap_mb {
        c.image_max_mb = c.image_max_mb.min(cap);
    }
    c
}
