//! 局域网剪贴板与配对：引擎启停、配对窗口、加入（设计 docs/design/sync-clipboard.md §3.1、§5.3）。

use super::*;
use crate::clip::image_cache::{self, ImageCache};
use crate::clip::image_share::ImageShare;
use crate::clip::pairing;
use wind_lan::{BrowseFilter, Discovery};

/// 图片缓存在同步状态目录下的子目录名。
pub(super) const CLIP_IMAGE_DIR: &str = "clip-images";

/// 加入方多久没查设备列表就停止浏览配对服务。
const PAIR_SCAN_IDLE: Duration = Duration::from_secs(5 * 60);

/// 剩余秒数，向上取整（刚打开报 300 而非 299）。
fn secs_up(d: Duration) -> u64 {
    d.as_millis().div_ceil(1000) as u64
}

/// 加入方对配对服务的浏览。
pub(super) struct PairScan {
    disc: Box<dyn Discovery + Send>,
    table: PeerTable,
    used: Instant,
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
            (Some(_), Some(dek)) if self.settings.clip.enabled && !self.clip_paused => {
                Some((self.state.device.clone(), dek.clone()))
            }
            _ => None,
        };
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
                        let mut engine = ClipEngine::with_writer(
                            dev.clone(),
                            &dek,
                            self.settings.clip,
                            (env.discovery)(),
                            self.cfg.link.clone(),
                            writer,
                        );
                        engine.set_image_share(self.clip_images().clone());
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
            e.set_settings(self.settings.clip);
            if let Some(w) = &self.clip_watch {
                w.set_images(self.settings.clip.images);
            }
        }
        if self
            .pair_scan
            .as_ref()
            .is_some_and(|s| s.used.elapsed() > PAIR_SCAN_IDLE)
        {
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

    fn lan_env(&self) -> Result<&LanEnv, String> {
        self.lan
            .as_ref()
            .ok_or_else(|| "本机不支持局域网配对".into())
    }

    /// 打开配对窗口（同时只开一个，再开即换新码）。
    pub(super) fn cmd_pair_open(&mut self) -> Result<Value, String> {
        let env = self.lan_env()?.clone();
        let dek = self.secrets.dek.clone().ok_or("本机还没有同步密钥")?;
        self.pair_window = None;
        let w = PairWindow::open(
            &self.state.device,
            dek,
            (env.discovery)(),
            env.clock.clone(),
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
                .browse(BrowseFilter {
                    own_dev: self.state.device.clone(),
                    own_tag: None,
                })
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
            .map(|e| e.peers())
            .unwrap_or_default()
            .into_iter()
            .map(|dev| json!({ "dev": dev }))
            .collect();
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
        Ok(json!({ "peers": peers, "pairing": pairing, "window": window }))
    }

    /// 凭配对码从 `peer`（`clip_peers` 里的配对设备）取得同步密钥。
    pub(super) fn cmd_pair_join(&mut self, args: &Value) -> Result<Value, String> {
        let code = str_arg(args, "code").unwrap_or_default().trim().to_string();
        let peer = str_arg(args, "peer").unwrap_or_default().to_string();
        if !pairing::valid_code(&code) {
            return Err("配对码应为 6 位数字".into());
        }
        // 文件同步在用的密钥不能被配对换掉：那会让本机与同步库对不上
        if self.secrets.dek.is_some() && self.settings.files_enabled() {
            return Err("本机已开启文件同步，请用同步密钥或配置文本加入".into());
        }
        let addr = self
            .pair_scan()?
            .table
            .pairing()
            .into_iter()
            .find(|p| p.dev == peer)
            .map(|p| p.addr)
            .ok_or("没找到该设备，请确认对方已打开配对窗口")?;
        let grant = pairing::join(addr, &code)?;
        let dek = Dek::from_base64(&grant.dek_b64).map_err(|e| crypto_error(&e))?;
        if self.secrets.dek.as_deref() != Some(dek.to_base64().as_str()) {
            // 换了密钥：之前在某个存储上的核对结论不再适用，与密钥一并写入
            let prev_bound = self.secrets.dek_backend_id.take();
            if let Err(e) = self.store_dek(&dek) {
                self.secrets.dek_backend_id = prev_bound;
                return Err(e);
            }
        }
        log!("已凭配对码从 {} 取得同步密钥", grant.host_device);
        self.pair_scan = None;
        // 设备号随状态落盘；引擎按新密钥启动
        self.save_state();
        self.reconcile_clip();
        Ok(json!({
            "ok": true,
            "host_device": grant.host_device,
            "key_check": Meta::new(&dek).check,
        }))
    }
}
