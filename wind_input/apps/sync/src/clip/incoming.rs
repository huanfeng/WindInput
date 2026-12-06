//! 接收端的任意文件（互传第二步，开关 `any-file`，docs/design/sync-transfer.md §4）：不超过自动接收上限、
//! 不是可执行类且磁盘够就直接取，否则进待确认表等用户接受 / 拒绝（5 分钟作废）；拒绝、作废、取消经 [`Msg::Reject`]
//! 告诉对方。剩余空间在预告到达、用户接受、开始取之前各看一次。

use std::sync::atomic::AtomicU8;

use super::outgoing::reason;
use super::*;
use crate::transfer::name::is_risky_ext;
use crate::transfer::space;

/// 同时等确认的上限，满了回忙。
pub(super) const MAX_PENDING: usize = 8;
/// 每台对端同时等确认的上限，超出回忙。
const MAX_PENDING_PER_PEER: usize = 3;
/// 同时挂着没返回的磁盘检查（目录、剩余空间）上限：慢速网络盘卡住时不无限起线程。
pub(super) const MAX_CHECKS: usize = 4;
/// 待确认多久作废。
pub(super) const PENDING_TTL: Duration = Duration::from_secs(5 * 60);
/// 记住的最近作废 id 数。
const RECENT_EXPIRED: usize = 32;
/// 通知对端（拒绝、作废、取消）的总时限。
const NOTIFY_DEADLINE: Duration = Duration::from_secs(3);

pub(super) const NO_SPACE: &str = "磁盘空间不足";
pub(super) const PEER_CANCELLED: &str = "对方已取消";
pub(super) const EXPIRED: &str = "已过期";
/// 已作废、已处理的 id 再操作。
const HANDLED: &str = "已处理";
/// 已全部收齐、保存成功后再取消。
const FINISHED: &str = "已完成";
/// 已全部收齐、保存失败后再取消。
const SAVE_FAILED: &str = "已失败";
/// 保存迟迟没有结果时再取消。
const SAVING: &str = "正在保存，请稍后再看";
/// 清除记录时等记录线程的上限。
const CLEAR_WAIT: Duration = Duration::from_secs(10);
/// 取消撞上收尾时等保存结果的上限。
const SETTLE_WAIT: Duration = Duration::from_secs(10);
/// 磁盘检查没查成（超时等）时的接受结果：待确认保留。
const CHECK_LATER: &str = "暂时无法检查磁盘，请稍后再试";
/// 已有用户接受的大文件在收。
const BIG_BUSY: &str = "已有文件在传输，请稍后再接受";
/// 开关关着时传输操作的回答。
pub const DISABLED_MSG: &str = wind_sync_ipc::TRANSFER_DISABLED;

/// 查 `dir` 所在磁盘的剩余字节；查不到为 None（按够用处理）。
pub(super) type SpaceFn = Arc<dyn Fn(&Path) -> Option<u64> + Send + Sync>;

pub(super) fn real_space() -> SpaceFn {
    Arc::new(|d| match space::free_bytes(d) {
        Ok(n) => Some(n),
        Err(e) => {
            log!("查不到 {} 的剩余空间（按够用处理）: {e}", d.display());
            None
        }
    })
}

/// 一份等用户确认的文件。
pub(super) struct PendingIn {
    pub(super) inc: Incoming,
    until: Instant,
}

/// [`RecvCtl::phase`]：收着。
const RUNNING: u8 = 0;
/// 已取消（结局记取消）。
const CANCELLED: u8 = 1;
/// 已全部收齐、正在保存：之后的取消等保存结果。
const FINISHING: u8 = 2;
/// 保存成功（结局已记）。
const SAVED: u8 = 3;
/// 保存失败（结局已记）。
const FAILED: u8 = 4;

/// 一份排队或正在收的任意文件：取消与收尾的状态、取数连接。
pub(super) struct RecvCtl {
    /// 取消与收尾二选一（原子切换）：先到的为准。
    phase: AtomicU8,
    /// 停止写入（取消已告知发送方、或对方已取消）：取数回调看它。
    abort: AtomicBool,
    /// 取消来自对方（发送方）。
    by_peer: AtomicBool,
    /// 取数连接在 [`Inflight`] 里的登记号；没连上为 None。
    pub(super) conn: Mutex<Option<usize>>,
    from: String,
    ip: Option<IpAddr>,
    /// 收尾有了结果时唤醒等着的取消。
    settled: (Mutex<()>, Condvar),
}

impl RecvCtl {
    pub(super) fn new(from: &str, ip: Option<IpAddr>) -> RecvCtl {
        RecvCtl {
            phase: AtomicU8::new(RUNNING),
            abort: AtomicBool::new(false),
            by_peer: AtomicBool::new(false),
            conn: Mutex::new(None),
            from: from.to_string(),
            ip,
            settled: (Mutex::new(()), Condvar::new()),
        }
    }

    /// 收尾的结局已记下：收尾中的改为成功或失败，唤醒等着的取消。
    pub(super) fn settle(&self, ok: bool) {
        let to = if ok { SAVED } else { FAILED };
        let _ = self
            .phase
            .compare_exchange(FINISHING, to, Ordering::SeqCst, Ordering::SeqCst);
        let _g = lock(&self.settled.0);
        self.settled.1.notify_all();
    }

    /// 等收尾出结果（最多 `max`），回当时的阶段。
    fn wait_settled(&self, max: Duration) -> u8 {
        let g = lock(&self.settled.0);
        let _g = self
            .settled
            .1
            .wait_timeout_while(g, max, |_| self.phase.load(Ordering::SeqCst) == FINISHING)
            .unwrap_or_else(|e| e.into_inner());
        self.phase.load(Ordering::SeqCst)
    }

    pub(super) fn cancelled(&self) -> bool {
        self.phase.load(Ordering::SeqCst) == CANCELLED
    }

    /// 要取消：收着的改为已取消，回 Ok(是否这次才取消的)；已在收尾或收尾已有结果回 Err。
    fn try_cancel(&self) -> Result<bool, ()> {
        match self
            .phase
            .compare_exchange(RUNNING, CANCELLED, Ordering::SeqCst, Ordering::SeqCst)
        {
            Ok(_) => Ok(true),
            Err(CANCELLED) => Ok(false),
            Err(_) => Err(()),
        }
    }

    /// 全部收齐、要改成最终名：收着的改为收尾中，回真；已取消回假（取消赢）。
    pub(super) fn try_finish(&self) -> bool {
        self.phase
            .compare_exchange(RUNNING, FINISHING, Ordering::SeqCst, Ordering::SeqCst)
            .is_ok()
    }

    /// 只置取消、不通知不断开（测试看改名前的检查）。
    #[cfg(test)]
    #[cfg_attr(not(feature = "any-file"), allow(dead_code))]
    pub(super) fn set_cancel_flag(&self) {
        let _ = self.try_cancel();
    }

    pub(super) fn aborted(&self) -> bool {
        self.abort.load(Ordering::SeqCst)
    }

    /// 发送方取消：收尾已开始的不算（对方已发完）。
    pub(super) fn mark_peer_cancelled(&self) {
        if self.try_cancel().is_ok() {
            self.by_peer.store(true, Ordering::SeqCst);
            self.abort.store(true, Ordering::SeqCst);
        }
    }
}

impl Inbox {
    /// 上报任意文件的状态变化。
    /// 名字、大小、对端与方向取自记录（每次都带，界面不必另查）。
    pub(super) fn file_state(&self, rec: &TransferRecord, state: TransferState, why: Option<&str>) {
        self.link.send(FromSync::TransferState {
            id: rec.id.clone(),
            state,
            reason: why.map(str::to_string),
            name: rec.name.clone(),
            size: rec.size,
            peer: rec.peer.clone(),
            dir: rec.dir,
        });
    }

    /// 任意文件接收失败：同 [`Inbox::fail_receive`]，另报状态。
    pub(super) fn fail_file(&self, rec: &TransferRecord, why: &str) {
        self.fail_receive(rec, why);
        self.file_state(rec, TransferState::Failed, Some(why));
    }

    /// 任意文件接收被取消（本机或对方）：记为取消，不报失败提示。
    pub(super) fn cancelled_receive(&self, rec: &TransferRecord, ctl: &RecvCtl) {
        let why = ctl.by_peer.load(Ordering::SeqCst).then_some(PEER_CANCELLED);
        log!(
            "互传 {} 已取消{}",
            rec.id,
            if why.is_some() { "（对方）" } else { "" }
        );
        self.record(&TransferRecord {
            state: TransferState::Cancelled,
            path: String::new(),
            ..rec.clone()
        });
        self.file_state(rec, TransferState::Cancelled, why);
    }

    /// 在辅助线程里做 `f`，至多等 [`DIR_CHECK_TIMEOUT`]：慢速网络盘卡住时为 None（没查成）。
    /// 每次检查各起一个线程；同时挂着没返回的已有 [`MAX_CHECKS`] 个时不再起，也为 None。
    pub(super) fn bounded(
        &self,
        what: &str,
        f: impl FnOnce() -> bool + Send + 'static,
    ) -> Option<bool> {
        if self.checks.fetch_add(1, Ordering::SeqCst) >= MAX_CHECKS {
            self.checks.fetch_sub(1, Ordering::SeqCst);
            log!("{what}：已有 {MAX_CHECKS} 个检查卡着没返回，按没查成处理");
            return None;
        }
        let (tx, rx) = mpsc::channel();
        let n = self.checks.clone();
        let spawned = std::thread::Builder::new()
            .name("sync-clip-dircheck".into())
            .spawn(move || {
                let ok = f();
                n.fetch_sub(1, Ordering::SeqCst);
                let _ = tx.send(ok);
            });
        if spawned.is_err() {
            self.checks.fetch_sub(1, Ordering::SeqCst);
            return None;
        }
        match rx.recv_timeout(DIR_CHECK_TIMEOUT) {
            Ok(ok) => Some(ok),
            Err(_) => {
                log!("{what}：检查超时，按没查成处理");
                None
            }
        }
    }

    /// `dir` 所在磁盘能否再收 `size` 字节（按 `space_copies` 份算，留出 [`space::SPACE_MARGIN`]）；没查成为 None。
    /// 查询本身失败（不支持的文件系统等）按够用。
    pub(super) fn check_space(&self, dir: &Path, size: u64) -> Option<bool> {
        let f = lock(&self.space).clone();
        let d = dir.to_path_buf();
        let need = size.saturating_mul(self.space_copies.load(Ordering::SeqCst));
        let r = self.bounded("查剩余空间", move || {
            f(&d).is_none_or(|free| space::enough(free, need))
        });
        if r == Some(false) {
            log!("{} 剩余空间不足以收下 {size} 字节", dir.display());
        }
        r
    }

    /// 收下任意文件的预告，回是否回执（假 = 回「忙」）。不超过自动接收上限、且不是可执行 / 脚本 /
    /// 快捷方式类（[`is_risky_ext`]，按清洗后的名字判）的直接排进接收队列，
    /// 否则进待确认表（满了回忙）并报 [`FromSync::TransferPending`]。超过单文件上限、接收目录不可用、
    /// 磁盘不够都回忙。同 id 只收一次。
    pub(super) fn accept_any_file(&self, o: FileOffer, ip: Option<IpAddr>) -> bool {
        let settings = lock(&self.state).settings.clone();
        if !settings.enabled {
            return false;
        }
        if !self.backlog().first_sight(&o.id) {
            let refused = lock(&self.refused).contains(&o.id);
            log!("重复的文件预告 {}，已忽略", o.id);
            return !refused;
        }
        let mut rec = TransferRecord {
            id: o.id.clone(),
            dir: Direction::In,
            peer: display_name(&o.from),
            name: sanitize(&o.name),
            size: o.size,
            ts: now_ms(),
            state: TransferState::Active,
            path: String::new(),
        };
        let max_mb = settings.file_max_mb;
        if o.size > u64::from(max_mb) << 20 {
            log!(
                "来自 {} 的文件 {}（{} 字节）超过本机上限 {max_mb} MB，不接收",
                o.from,
                o.id,
                o.size
            );
            if settings.notify != wind_sync_ipc::ClipNotify::Off {
                self.link.send(FromSync::ClipNotice {
                    kind: ClipNotice::IncomingTooLarge { max_mb },
                });
            }
            rec.state = TransferState::Rejected;
            self.record(&rec);
            self.remember_refused(&o.id);
            return false;
        }
        log!("收到文件预告 {}（来自 {}，{} 字节）", o.id, o.from, o.size);
        let Probe::Yes(dir) = self.probe_dir() else {
            self.refuse(&rec, "无法使用接收目录");
            return false;
        };
        match self.check_space(&dir, o.size) {
            Some(true) => {}
            Some(false) => {
                self.refuse(&rec, NO_SPACE);
                return false;
            }
            // 没查成：回执前不能久等，按目录不可用回忙
            None => {
                self.refuse(&rec, "无法使用接收目录");
                return false;
            }
        }
        let inc = Incoming {
            ctl: Some(Arc::new(RecvCtl::new(&o.from, ip))),
            rec,
            from: o.from,
            ip,
            kind: FileKind::File,
            to: Target::Dir(dir),
        };
        // 可执行 / 脚本 / 快捷方式类再小也要确认
        let risky = is_risky_ext(&inc.rec.name);
        if !risky && o.size <= u64::from(settings.auto_accept_mb) << 20 {
            return self.queue_receive(inc).is_ok();
        }
        self.hold(inc, risky)
    }

    /// 进待确认表并上报；满了报失败、回假。
    fn hold(&self, mut inc: Incoming, risky: bool) -> bool {
        let ttl = *lock(&self.pending_ttl);
        let expires_at_ms = now_ms() + ttl.as_millis() as u64;
        inc.rec.state = TransferState::Pending;
        let ev = FromSync::TransferPending {
            id: inc.rec.id.clone(),
            from_name: inc.rec.peer.clone(),
            from_key: self.stable_peer_key(&inc.from, inc.ip),
            name: inc.rec.name.clone(),
            size: inc.rec.size,
            kind: TransferKind::File,
            expires_at_ms,
            risky,
        };
        {
            let mut p = lock(&self.pending_in);
            let same = p.iter().filter(|e| e.inc.from == inc.from).count();
            if p.len() >= MAX_PENDING || same >= MAX_PENDING_PER_PEER {
                drop(p);
                log!(
                    "待确认的文件太多（共或来自 {} 的），{} 回忙",
                    inc.from,
                    inc.rec.id
                );
                self.refuse(&inc.rec, "待确认的文件过多，请先处理");
                return false;
            }
            self.record(&inc.rec);
            p.push(PendingIn {
                inc,
                until: Instant::now() + ttl,
            });
        }
        self.link.send(ev);
        self.kick_timer();
        true
    }

    /// 记为传输中并排进接收队列；排不进时报失败、回原因。
    fn queue_receive(&self, mut inc: Incoming) -> Result<(), &'static str> {
        inc.rec.state = TransferState::Active;
        self.record(&inc.rec);
        let id = inc.rec.id.clone();
        if let Some(c) = &inc.ctl {
            lock(&self.receiving).insert(id.clone(), c.clone());
        }
        let job = Job::Receive(inc);
        let sent = match lock(&self.prefetch).as_ref() {
            Some(tx) => tx.try_send(job).map_err(|e| match e {
                TrySendError::Full(j) => (j, "接收队列已满，请稍后重发"),
                TrySendError::Disconnected(j) => (j, "无法接收（接收线程未运行）"),
            }),
            None => Err((job, "无法接收（接收线程未运行）")),
        };
        if let Err((Job::Receive(inc), why)) = sent {
            lock(&self.receiving).remove(&id);
            self.refuse(&inc.rec, why);
            return Err(why);
        }
        Ok(())
    }

    fn take_pending(&self, id: &str) -> Option<PendingIn> {
        let mut p = lock(&self.pending_in);
        let i = p.iter().position(|e| e.inc.rec.id == id)?;
        Some(p.remove(i))
    }

    /// 不在待确认表里的 id：刚作废的第一次报「已过期」（并上报失败状态），之后与其他已处理的一样
    /// 只回「已处理」、不再发事件。
    fn gone(&self, id: &str) -> String {
        let rec = {
            let mut x = lock(&self.expired_ids);
            x.iter().position(|r| r.id == id).and_then(|i| x.remove(i))
        };
        if let Some(rec) = rec {
            self.file_state(&rec, TransferState::Failed, Some(EXPIRED));
            return EXPIRED.into();
        }
        HANDLED.into()
    }

    /// 用户接受：未过期、接收目录可用、磁盘仍够才开始取。磁盘确实不够时这份作废并告诉对方；
    /// 没查成（超时等）时保留待确认、请用户稍后再试。超过自动接收上限的大文件在独立线程里收，
    /// 同时只收一份：已有一份在收时回错误、保留待确认。
    pub(super) fn transfer_accept(&self, id: &str) -> Result<(), String> {
        if !ANY_FILE {
            return Err(DISABLED_MSG.into());
        }
        let size = {
            let p = lock(&self.pending_in);
            match p.iter().find(|e| e.inc.rec.id == id) {
                Some(e) if e.until <= Instant::now() => None,
                Some(e) => Some(e.inc.rec.size),
                None => {
                    drop(p);
                    return Err(self.gone(id));
                }
            }
        };
        let Some(size) = size else {
            // 计时线程还没来得及作废
            if let Some(e) = self.take_pending(id) {
                self.expire_pending(e);
            }
            return Err(self.gone(id));
        };
        let big = size > u64::from(lock(&self.state).settings.auto_accept_mb) << 20;
        if big && lock(&self.big_file).is_some() {
            return Err(BIG_BUSY.into());
        }
        let dir = match self.probe_dir() {
            Probe::Yes(d) => d,
            Probe::No => return Err("无法使用接收目录".into()),
            Probe::Unknown => return Err(CHECK_LATER.into()),
        };
        match self.check_space(&dir, size) {
            Some(true) => {}
            None => return Err(CHECK_LATER.into()),
            Some(false) => {
                if let Some(e) = self.take_pending(id) {
                    self.record(&TransferRecord {
                        state: TransferState::Failed,
                        ..e.inc.rec.clone()
                    });
                    self.file_state(&e.inc.rec, TransferState::Failed, Some(NO_SPACE));
                    self.notify_bg(&e.inc.from, e.inc.ip, id, reason::NO_SPACE);
                }
                return Err(NO_SPACE.into());
            }
        }
        if big {
            let mut g = lock(&self.big_file);
            if g.is_some() {
                return Err(BIG_BUSY.into());
            }
            let Some(mut e) = self.take_pending(id) else {
                drop(g);
                return Err(self.gone(id));
            };
            *g = Some(id.to_string());
            drop(g);
            e.inc.to = Target::Dir(dir);
            log!("用户接受了文件 {id}（大文件，单独接收）");
            self.start_big(e.inc);
            return Ok(());
        }
        let Some(mut e) = self.take_pending(id) else {
            return Err(self.gone(id));
        };
        e.inc.to = Target::Dir(dir);
        let (from, ip, rec) = (e.inc.from.clone(), e.inc.ip, e.inc.rec.clone());
        log!("用户接受了文件 {id}");
        self.queue_receive(e.inc).map_err(|why| {
            self.file_state(&rec, TransferState::Failed, Some(why));
            self.notify_bg(&from, ip, id, reason::FAILED);
            why.to_string()
        })
    }

    /// 在独立的文件接收线程里收一份用户接受的大文件（不占预取 / 第一步的接收线程）；收完放开名额。
    fn start_big(&self, mut inc: Incoming) {
        inc.rec.state = TransferState::Active;
        self.record(&inc.rec);
        let (rec, from, ip) = (inc.rec.clone(), inc.from.clone(), inc.ip);
        if let Some(c) = &inc.ctl {
            lock(&self.receiving).insert(rec.id.clone(), c.clone());
        }
        let fetcher = match (
            self.me.get().and_then(Weak::upgrade),
            lock(&self.net).clone(),
        ) {
            (Some(inbox), Some((peers, psk))) => Some(ImageFetcher {
                dev: self.dev.clone(),
                inbox,
                peers,
                psk,
                deadline: None,
                peer_wait: FETCH_PEER_WAIT,
            }),
            _ => None,
        };
        let spawned = fetcher
            .ok_or_else(|| "引擎没在运行".to_string())
            .and_then(|f| {
                std::thread::Builder::new()
                    .name("sync-clip-file".into())
                    .spawn(move || {
                        f.run_receive(inc);
                        *lock(&f.inbox.big_file) = None;
                    })
                    .map_err(|e| e.to_string())
            });
        if let Err(e) = spawned {
            log!("文件接收线程没能启动: {e}");
            *lock(&self.big_file) = None;
            lock(&self.receiving).remove(&rec.id);
            self.fail_file(&rec, "无法接收（接收线程未运行）");
            self.notify_bg(&from, ip, &rec.id, reason::FAILED);
        }
    }

    /// 用户拒绝：记为拒绝并告诉对方。
    pub(super) fn transfer_reject(&self, id: &str) -> Result<(), String> {
        if !ANY_FILE {
            return Err(DISABLED_MSG.into());
        }
        let Some(e) = self.take_pending(id) else {
            return Err(self.gone(id));
        };
        log!("用户拒绝了文件 {id}");
        self.record(&TransferRecord {
            state: TransferState::Rejected,
            ..e.inc.rec.clone()
        });
        self.file_state(&e.inc.rec, TransferState::Rejected, Some("已拒绝"));
        self.notify_bg(&e.inc.from, e.inc.ip, id, reason::REJECTED);
        Ok(())
    }

    /// 取消：待确认的等同拒绝；正在收的告诉对方后断开；本机发出的见 [`Inbox::cancel_out`]。
    pub(super) fn transfer_cancel(&self, id: &str) -> Result<(), String> {
        if !ANY_FILE {
            return Err(DISABLED_MSG.into());
        }
        if lock(&self.pending_in).iter().any(|e| e.inc.rec.id == id) {
            return self.transfer_reject(id);
        }
        let ctl = lock(&self.receiving).get(id).cloned();
        if let Some(c) = ctl {
            return self.cancel_in(id, c);
        }
        if let Some(r) = self.cancel_out(id) {
            return r;
        }
        Err(HANDLED.into())
    }

    /// 取消正在收的：先记下（结局按取消记），再告诉发送方、然后断开取数连接——发送方先知道是取消，
    /// 双方都记「已取消」（发送方若已发完记了完成，收到通知后改记取消）。没开始取的出队时就不取了。
    /// 已全部收齐、正在保存的等保存结果：成功回「已完成」、失败回「已失败」，与记录一致。
    fn cancel_in(&self, id: &str, c: Arc<RecvCtl>) -> Result<(), String> {
        match c.try_cancel() {
            Ok(true) => {}
            Ok(false) => return Ok(()),
            Err(()) => {
                return Err(match c.wait_settled(SETTLE_WAIT) {
                    SAVED => FINISHED,
                    FAILED => SAVE_FAILED,
                    _ => SAVING,
                }
                .into());
            }
        }
        log!("取消接收 {id}");
        let Some(me) = self.me.get().and_then(Weak::upgrade) else {
            return Ok(());
        };
        let id = id.to_string();
        let run = move || {
            me.notify(&c.from, c.ip, &id, reason::CANCELLED);
            // 发送方已知是取消：再停写、断开
            c.abort.store(true, Ordering::SeqCst);
            if let Some(n) = *lock(&c.conn) {
                me.inflight.cut(n);
            }
        };
        if let Err(e) = std::thread::Builder::new()
            .name("sync-clip-cancel".into())
            .spawn(run)
        {
            log!("取消线程没能启动: {e}");
        }
        Ok(())
    }

    /// 接收端收到发送方的取消：待确认的撤掉，正在收的断开（结局记为对方已取消）。
    pub(super) fn in_cancelled_by_peer(&self, from: &str, id: &str) {
        let taken = {
            let mut p = lock(&self.pending_in);
            p.iter()
                .position(|e| e.inc.rec.id == id && e.inc.from == from)
                .map(|i| p.remove(i))
        };
        if let Some(e) = taken {
            log!("{from} 撤回了待确认的文件 {id}");
            self.record(&TransferRecord {
                state: TransferState::Cancelled,
                ..e.inc.rec.clone()
            });
            self.file_state(&e.inc.rec, TransferState::Cancelled, Some(PEER_CANCELLED));
            return;
        }
        let ctl = lock(&self.receiving).get(id).cloned();
        if let Some(c) = ctl.filter(|c| c.from == from) {
            c.mark_peer_cancelled();
            if let Some(n) = *lock(&c.conn) {
                self.inflight.cut(n);
            }
        }
    }

    /// 收到 [`Msg::Reject`]：本机发出的按被拒处理，否则看是不是发送方撤回了发给本机的。
    pub(super) fn on_reject(&self, from: &str, id: &str, code: &str) {
        if !self.out_rejected(from, id, code) && code == reason::CANCELLED {
            self.in_cancelled_by_peer(from, id);
        }
    }

    /// 待确认的作废：记为拒绝、上报，告诉对方。
    fn expire_pending(&self, e: PendingIn) {
        let id = e.inc.rec.id.clone();
        log!("待确认的文件 {id} 已作废");
        {
            let mut x = lock(&self.expired_ids);
            if x.len() >= RECENT_EXPIRED {
                x.pop_front();
            }
            x.push_back(e.inc.rec.clone());
        }
        self.record(&TransferRecord {
            state: TransferState::Rejected,
            ..e.inc.rec.clone()
        });
        self.file_state(&e.inc.rec, TransferState::Rejected, Some(EXPIRED));
        self.notify_bg(&e.inc.from, e.inc.ip, &id, reason::EXPIRED);
    }

    /// 处理到期的待确认与文件源。
    fn expire_due(&self, now: Instant) {
        let due: Vec<PendingIn> = {
            let mut p = lock(&self.pending_in);
            let (due, keep) = std::mem::take(&mut *p)
                .into_iter()
                .partition(|e| e.until <= now);
            *p = keep;
            due
        };
        for e in due {
            self.expire_pending(e);
        }
        self.expire_sources(now);
    }

    fn next_deadline(&self) -> Option<Instant> {
        let p = lock(&self.pending_in).iter().map(|e| e.until).min();
        match (p, self.next_source_deadline()) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }
    }

    /// 有新的到期项：计时线程在跑就叫醒它重算，没跑就起一个。没有到期项时线程退出（空闲不醒）。
    pub(super) fn kick_timer(&self) {
        #[cfg(test)]
        if self.timer_off.load(Ordering::SeqCst) {
            return;
        }
        let mut running = lock(&self.timer);
        if *running {
            self.timer_cv.notify_all();
            return;
        }
        let Some(me) = self.me.get().and_then(Weak::upgrade) else {
            return;
        };
        *running = true;
        let spawned = std::thread::Builder::new()
            .name("sync-clip-expire".into())
            .spawn(move || me.run_timer());
        if let Err(e) = spawned {
            *running = false;
            log!("作废计时线程没能启动: {e}");
        }
    }

    fn run_timer(&self) {
        let mut g = lock(&self.timer);
        loop {
            if self.stopped.load(Ordering::SeqCst) {
                *g = false;
                return;
            }
            // 到期处理要记录、通知对端：不在计时锁里做
            drop(g);
            self.expire_due(Instant::now());
            g = lock(&self.timer);
            if self.stopped.load(Ordering::SeqCst) {
                *g = false;
                return;
            }
            // 锁里重算：放锁期间新加的项要么已在表里，要么随后叫醒本线程
            match self.next_deadline() {
                None => {
                    *g = false;
                    return;
                }
                Some(t) => {
                    let left = t.saturating_duration_since(Instant::now());
                    if !left.is_zero() {
                        g = self
                            .timer_cv
                            .wait_timeout(g, left)
                            .unwrap_or_else(|e| e.into_inner())
                            .0;
                    }
                }
            }
        }
    }

    /// 引擎停掉：待确认的作废（记失败）、没开始发的源撤掉、计时线程退出。
    pub(super) fn drop_transfers(&self) {
        for e in std::mem::take(&mut *lock(&self.pending_in)) {
            self.record(&TransferRecord {
                state: TransferState::Failed,
                ..e.inc.rec.clone()
            });
            self.file_state(&e.inc.rec, TransferState::Failed, Some("剪贴板同步已停止"));
            self.notify_bg(&e.inc.from, e.inc.ip, &e.inc.rec.id, reason::FAILED);
        }
        self.drop_sources();
        let _g = lock(&self.timer);
        self.timer_cv.notify_all();
    }

    /// 清除已结束的传输记录（文件重写，内存里最近的一并清），回清掉的条数。
    pub(super) fn transfer_clear(&self) -> Result<usize, String> {
        if !ANY_FILE {
            return Err(DISABLED_MSG.into());
        }
        // 与 record() 同在 transfer 锁内：之前排队的追加先写完再清（交给记录线程按序做）
        let rx = {
            let t = lock(&self.transfer);
            lock(&self.recent).retain(|r| !crate::transfer::record::is_ended(r.state));
            match (&t.records, t.log.clone()) {
                (Some(tx), _) => {
                    let (done, rx) = mpsc::channel();
                    tx.send(RecordJob::Clear(done))
                        .map_err(|_| "传输记录线程已停止".to_string())?;
                    rx
                }
                (None, Some(l)) => {
                    return l
                        .clear_ended(now_ms())
                        .map_err(|e| format!("清除传输记录失败: {e}"));
                }
                (None, None) => return Ok(0),
            }
        };
        match rx.recv_timeout(CLEAR_WAIT) {
            Ok(r) => r.map_err(|e| format!("清除传输记录失败: {e}")),
            Err(_) => Err("清除传输记录超时".into()),
        }
    }

    /// 传输记录，最近在前：记录文件里已有的，叠上内存里最近写出的（不等记录线程）。
    pub(super) fn transfer_list(&self) -> Vec<TransferRecord> {
        let log = lock(&self.transfer).log.clone();
        let mut by_id: HashMap<String, TransferRecord> = log
            .map(|l| l.list(now_ms()))
            .unwrap_or_default()
            .into_iter()
            .map(|r| (r.id.clone(), r))
            .collect();
        for r in lock(&self.recent).iter() {
            by_id.insert(r.id.clone(), r.clone());
        }
        let mut v: Vec<TransferRecord> = by_id.into_values().collect();
        v.sort_by_key(|r| std::cmp::Reverse(r.ts));
        v.truncate(crate::transfer::record::MAX_RECORDS);
        v
    }

    /// 在后台通知对端（不等结果）。对端在这里就查好：引擎正在停时设备表随后会清空。
    pub(super) fn notify_bg(&self, dev: &str, ip: Option<IpAddr>, id: &str, code: &'static str) {
        let Some((p, psk)) = self.find_peer(dev, ip) else {
            log!("{dev} 不在线，传输 {id} 的结果（{code}）没能告诉它");
            return;
        };
        let (me, id) = (self.dev.clone(), id.to_string());
        if let Err(e) = std::thread::Builder::new()
            .name("sync-clip-notify".into())
            .spawn(move || {
                send_reject(&p, &psk, &me, &id, code);
            })
        {
            log!("通知线程没能启动: {e}");
        }
    }

    /// 对端的稳定标识：设备号；没有时取同地址在线对端的实例 key。
    fn stable_peer_key(&self, dev: &str, ip: Option<IpAddr>) -> String {
        if !dev.is_empty() {
            return dev.to_string();
        }
        let peers = lock(&self.net)
            .as_ref()
            .map(|(p, _)| p.clip())
            .unwrap_or_default();
        peers
            .into_iter()
            .find(|p| Some(p.addr.ip()) == ip)
            .map(|p| p.inst)
            .unwrap_or_default()
    }

    fn find_peer(&self, dev: &str, ip: Option<IpAddr>) -> Option<(Peer, LanPsk)> {
        let (peers, psk) = lock(&self.net).clone()?;
        let online: Vec<Peer> = peers.clip().into_iter().filter(|p| p.dev == dev).collect();
        let p = online
            .iter()
            .find(|p| Some(p.addr.ip()) == ip)
            .or(online.first())
            .cloned()?;
        Some((p, psk))
    }

    /// 同 [`Inbox::notify_bg`]，等送达；回是否送达。
    fn notify(&self, dev: &str, ip: Option<IpAddr>, id: &str, code: &str) -> bool {
        match self.find_peer(dev, ip) {
            Some((p, psk)) => send_reject(&p, &psk, &self.dev, id, code),
            None => {
                log!("{dev} 不在线，传输 {id} 的结果（{code}）没能告诉它");
                false
            }
        }
    }
}

/// 经一条短连接把 [`Msg::Reject`] 发给 `p` 并等回执（同取数的拨号方式）。不看本机引擎是否已停：
/// 停引擎时丢弃的待确认也要告诉对方。
fn send_reject(p: &Peer, psk: &LanPsk, me: &str, id: &str, code: &str) -> bool {
    let end = Instant::now() + NOTIFY_DEADLINE;
    let msg = Msg::Reject {
        id: id.to_string(),
        reason: code.to_string(),
    };
    let r = TcpStream::connect_timeout(&p.addr, CONNECT_TIMEOUT)
        .map_err(LanError::Io)
        .and_then(|s| {
            let _ = s.set_nodelay(true);
            SecureChannel::connect_within(s, psk, me, end, IO_TIMEOUT)
        })
        .and_then(|mut ch| push(&mut ch, &msg, end));
    match r {
        Ok(()) => true,
        Err(e) => {
            log!("告诉 {} 传输 {id} 的结果（{code}）失败: {e}", p.dev);
            false
        }
    }
}

/// 记下最近写出的一条（同 id 以新的为准），至多留 [`crate::transfer::record::MAX_RECORDS`] 条。
pub(super) fn remember_recent(v: &mut Vec<TransferRecord>, r: &TransferRecord) {
    v.retain(|x| x.id != r.id);
    v.push(r.clone());
    if v.len() > crate::transfer::record::MAX_RECORDS {
        v.remove(0);
    }
}
