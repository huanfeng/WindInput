//! 发送端的任意文件（互传第二步，开关 `any-file`，docs/design/sync-transfer.md §3）：文件源表、
//! 逐块读出发送（不整份进内存）、被拒 / 取消 / 作废。
//!
//! 文件源在发出预告前登记，对方来取时按块读：每块前看引擎是否已停、传输是否被取消、源文件是否还够长，
//! 任一不符即中止（绝不发出短于声明的内容）。取完、失败、被拒、取消、作废都撤掉源（句柄随之关闭）。

use std::sync::atomic::AtomicU8;

use super::*;

/// 要发送的文件：本机路径，或宿主交来的已打开文件（手机经 fd 交来，由引擎负责关闭）。
#[derive(Debug)]
pub enum FileSource {
    Path(PathBuf),
    Fd(File),
}

/// 发送文件时每块之前调用：`(已发字节, 总字节)`；发完最后一块后再调一次，此时两数相等（测试用）。
#[cfg(test)]
pub(super) type ServeHook = Arc<dyn Fn(u64, u64) + Send + Sync>;

const CANCEL_NONE: u8 = 0;
/// 本机取消。
const CANCEL_OWN: u8 = 1;
/// 对方（接收方）取消。
const CANCEL_PEER: u8 = 2;
/// 对方（接收方）收不成了（写盘失败等）。
const CANCEL_PEER_FAILED: u8 = 3;

/// 记住的最近发完的份数（见 [`Inbox::done_then_cancelled`]）。
const RECENT_OUT_DONE: usize = 32;

/// 进度上报的最小间隔（收齐那一块总会报）。
const PROGRESS_EVERY: Duration = Duration::from_millis(250);
/// 任意文件取数按至少这个速度给总时限（字节 / 秒），另加一分钟余量。
const FILE_MIN_RATE: u64 = 256 * 1024;

/// 一份任意文件的总时限：按 [`FILE_MIN_RATE`] 算，另加一分钟；2 GiB 约两个多小时。
/// 单块仍受 [`CHUNK_IO_TIMEOUT`] 约束，慢吐字节的对端拖不住。
pub(super) fn file_deadline(size: u64) -> Duration {
    Duration::from_secs(60 + size / FILE_MIN_RATE)
}

/// 一份待取的文件源。
pub(super) struct OutSource {
    file: File,
    /// 按路径发送时的路径（每块前看它是否还在、还够长）。
    path: Option<PathBuf>,
    pub(super) size: u64,
    /// 目标设备：只给它取。
    pub(super) peer: Peer,
    /// 同圈有同号设备时只给这个地址来取。
    want_ip: Option<IpAddr>,
    /// 记录模板（`ts` 固定为发出时刻）。
    rec: TransferRecord,
    /// 一直没人来取，到这时撤掉。
    pub(super) until: Instant,
    pub(super) serving: AtomicBool,
    cancel: AtomicU8,
}

impl OutSource {
    /// 源是否仍不短于声明的大小：打开的句柄与（按路径发送时）路径都要看。
    fn check_len(&self) -> Result<(), String> {
        let n = self
            .file
            .metadata()
            .map_err(|_| "源文件无法读取".to_string())?
            .len();
        if n < self.size {
            return Err("源文件在发送中被改动".into());
        }
        if let Some(p) = &self.path {
            match fs::metadata(p) {
                Ok(m) if m.len() >= self.size => {}
                Ok(_) => return Err("源文件在发送中被改动".into()),
                Err(_) => return Err("源文件已被删除或无法访问".into()),
            }
        }
        Ok(())
    }
}

/// 一次发送的结局。
pub(super) enum Served {
    Done,
    Cancelled(Option<String>),
    Failed(String),
}

/// 对方在取数连接上通知取消。
#[derive(Debug)]
struct PeerCancelled;

impl std::fmt::Display for PeerCancelled {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("对方已取消")
    }
}

impl std::error::Error for PeerCancelled {}

pub(super) fn peer_cancelled() -> LanError {
    LanError::Io(std::io::Error::other(PeerCancelled))
}

pub(super) fn is_peer_cancelled(e: &LanError) -> bool {
    matches!(e, LanError::Io(io) if io.get_ref().is_some_and(|x| x.is::<PeerCancelled>()))
}

/// 按间隔上报进度。
pub(super) struct Progress {
    id: String,
    total: u64,
    dir: Direction,
    last: Option<Instant>,
}

impl Progress {
    pub(super) fn new(id: &str, total: u64, dir: Direction) -> Progress {
        Progress {
            id: id.to_string(),
            total,
            dir,
            last: None,
        }
    }

    pub(super) fn tick(&mut self, link: &dyn CoreLink, done: u64) {
        let now = Instant::now();
        if done < self.total && self.last.is_some_and(|t| now - t < PROGRESS_EVERY) {
            return;
        }
        self.last = Some(now);
        link.send(FromSync::TransferProgress {
            id: self.id.clone(),
            done,
            total: self.total,
            dir: self.dir,
        });
    }
}

/// 从 `off` 起读满 `buf`；读到文件尾还没满即报错（源变短）。
fn read_exact_at(f: &File, buf: &mut [u8], off: u64) -> std::io::Result<()> {
    let mut got = 0;
    while got < buf.len() {
        let n = read_at(f, &mut buf[got..], off + got as u64)?;
        if n == 0 {
            return Err(std::io::ErrorKind::UnexpectedEof.into());
        }
        got += n;
    }
    Ok(())
}

#[cfg(unix)]
fn read_at(f: &File, buf: &mut [u8], off: u64) -> std::io::Result<usize> {
    std::os::unix::fs::FileExt::read_at(f, buf, off)
}

#[cfg(windows)]
fn read_at(f: &File, buf: &mut [u8], off: u64) -> std::io::Result<usize> {
    std::os::windows::fs::FileExt::seek_read(f, buf, off)
}

/// 拒绝 / 取消在线上用的原因码，与界面文案分开。
pub(super) mod reason {
    pub const REJECTED: &str = "rejected";
    pub const EXPIRED: &str = "expired";
    pub const CANCELLED: &str = "cancelled";
    pub const NO_SPACE: &str = "no_space";
    pub const FAILED: &str = "failed";
    pub const UNSUPPORTED: &str = "unsupported";
}

/// 发送方收到对方的拒绝原因码：记成什么状态、给用户看的文字。
fn reject_meaning(code: &str) -> (TransferState, &'static str) {
    // 新码带 `code:` 前缀，较早的几个裸码照旧认
    let code = wind_lan::reject_code(code).unwrap_or(code);
    match code {
        reason::UNSUPPORTED => (TransferState::Failed, "对方版本不支持，请升级清风输入法"),
        reason::REJECTED => (TransferState::Rejected, "对方已拒绝"),
        reason::EXPIRED => (TransferState::Rejected, "对方未响应"),
        // 接收方此时记的是失败：两边一致
        reason::NO_SPACE => (TransferState::Failed, "对方磁盘空间不足"),
        reason::CANCELLED => (TransferState::Cancelled, incoming::PEER_CANCELLED),
        _ => (TransferState::Failed, "对方无法接收"),
    }
}

impl ClipSender {
    /// 选定的目标设备与（撞号时）限定的取数地址。
    pub(super) fn target_peer(&self, target: &str) -> Result<(Peer, Option<IpAddr>), SendError> {
        let online = self.peers.clip();
        if online.is_empty() {
            return Err(SendError::NoPeer);
        }
        let peer = online
            .iter()
            .find(|p| p.inst == target)
            .cloned()
            .ok_or(SendError::Offline)?;
        // 「发送到」（文字、图片、文件）都走文件互传：先看对端公告的版本与能力，不发过去再被拒
        if !compatible(&peer) {
            return Err(SendError::PeerIncompatible);
        }
        if !takes_files(&peer) {
            return Err(SendError::PeerNoFiles);
        }
        // 同圈另有同号设备时才按地址区分；不撞号只认设备号（对端可能从别的网卡来取）
        let twin = online.iter().any(|p| p.inst != target && p.dev == peer.dev);
        let ip = twin.then(|| peer.addr.ip());
        Ok((peer, ip))
    }

    /// 发任意文件：登记文件源后发 [`FileOffer`]（不带缩略图），等对方回执；回 id。
    pub(super) fn send_file(
        &self,
        target: &str,
        source: FileSource,
        name: &str,
    ) -> Result<String, SendError> {
        if !ANY_FILE {
            return Err(SendError::Disabled);
        }
        let inbox = &self.inbox;
        let end = Instant::now() + *lock(&inbox.deliver_deadline);
        let settings = lock(&inbox.state).settings.clone();
        if !settings.enabled {
            return Err(SendError::Disabled);
        }
        let Some(outbox) = &self.outbox else {
            return Err(SendError::NotRunning);
        };
        let (file, path) = match source {
            // 先看是不是普通文件：FIFO 之类打开时就会卡住
            FileSource::Path(p) if !fs::metadata(&p).is_ok_and(|m| m.is_file()) => {
                log!("要发送的不是普通文件，不发");
                return Err(SendError::Failed);
            }
            FileSource::Path(p) => match File::open(&p) {
                Ok(f) => (f, Some(p)),
                Err(e) => {
                    log!("要发送的文件打不开: {e}");
                    return Err(SendError::Failed);
                }
            },
            FileSource::Fd(f) => (f, None),
        };
        let size = match file.metadata() {
            Ok(m) if m.is_file() => m.len(),
            _ => return Err(SendError::Failed),
        };
        if size == 0 {
            return Err(SendError::Empty);
        }
        let max = (u64::from(settings.file_max_mb) << 20).min(MAX_FILE);
        if size > max {
            return Err(SendError::TooLarge {
                max_mb: settings.file_max_mb,
            });
        }
        let (peer, want_ip) = self.target_peer(target)?;
        let ts = now_ms();
        let id = new_id(&self.dev, ts);
        let name = sanitize(name);
        let ttl = *lock(&inbox.pending_ttl);
        let until = Instant::now() + ttl + ttl / 5;
        let rec = TransferRecord {
            id: id.clone(),
            dir: Direction::Out,
            peer: display_name(&peer.dev),
            name: name.clone(),
            size,
            ts,
            state: TransferState::Pending,
            path: path
                .as_ref()
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_default(),
        };
        let src = Arc::new(OutSource {
            file,
            path,
            size,
            peer: peer.clone(),
            want_ip,
            rec: rec.clone(),
            until,
            serving: AtomicBool::new(false),
            cancel: AtomicU8::new(CANCEL_NONE),
        });
        // 先登记、先记待取：对方可能在本机收到回执前就已取完
        lock(&inbox.out_sources).insert(id.clone(), src);
        inbox.outgoing_add_until(&id, until);
        inbox.record(&rec);
        inbox.backlog().first_sight(&id);
        log!("发送到 {}：文件预告 {id}（{size} 字节）", peer.dev);
        let msg = Msg::FileOffer(FileOffer {
            id: id.clone(),
            from: self.dev.clone(),
            ts,
            name,
            size,
            mime: "application/octet-stream".into(),
            kind: FileKind::File,
            thumb_png: Vec::new(),
        });
        let (tx, rx) = mpsc::channel();
        let r = match outbox.send(Out::To {
            peer,
            msg,
            end,
            reply: tx,
        }) {
            Ok(()) => rx
                .recv_timeout(end.saturating_duration_since(Instant::now()) + REPLY_GRACE)
                .unwrap_or(Err(SendError::Failed)),
            Err(_) => Err(SendError::NotRunning),
        };
        if let Err(e) = r {
            // 对方已开始取（回执丢了）就不撤，结局由取数连接定
            if let Some(src) = inbox.take_idle_source(&id) {
                inbox.outgoing_done(&id);
                inbox.record(&TransferRecord {
                    state: TransferState::Failed,
                    ..src.rec.clone()
                });
            }
            return Err(e);
        }
        inbox.kick_timer();
        Ok(id)
    }
}

impl Inbox {
    /// 在途发送 +1，最晚算到 `until`。
    pub(super) fn outgoing_add_until(&self, id: &str, until: Instant) {
        lock(&self.outgoing).insert(id.to_string(), until);
    }

    /// 预告没发成且原因要让用户看到（如对方版本太旧）：撤掉还没开始发的文件源并记为失败。
    pub(super) fn fail_offer(&self, id: &str, why: &str) {
        if let Some(src) = self.take_idle_source(id) {
            self.outgoing_done(id);
            self.finish_out(&src, TransferState::Failed, Some(why));
        }
    }

    /// 撤掉一个还没开始发的文件源；正在发或不在册为 None。
    fn take_idle_source(&self, id: &str) -> Option<Arc<OutSource>> {
        let mut t = lock(&self.out_sources);
        if t.get(id)?.serving.load(Ordering::SeqCst) {
            return None;
        }
        t.remove(id)
    }

    /// 发送端一份文件的结局：记录并上报状态。
    pub(super) fn finish_out(&self, src: &OutSource, state: TransferState, why: Option<&str>) {
        log!(
            "发送 {} 结束：{state:?}{}",
            src.rec.id,
            why.map(|w| format!("（{w}）")).unwrap_or_default()
        );
        self.record(&TransferRecord {
            state,
            ..src.rec.clone()
        });
        self.file_state(&src.rec, state, why);
    }

    /// 对方来取任意文件：不是文件源的 id 回 None（交给图片缓存那条路）。只给目标设备、未被取消、
    /// 同时只发一份；名额满了回忙（对方稍后重取）。
    pub(super) fn serve_file(&self, from: &str, ip: Option<IpAddr>, id: &str) -> Option<Verdict> {
        let src = lock(&self.out_sources).get(id).cloned()?;
        if src.peer.dev != from || src.want_ip.is_some_and(|w| Some(w) != ip) {
            log!("{from} 要发给 {} 的文件 {id}，拒绝", src.peer.dev);
            return Some(Verdict::Reject);
        }
        if src.cancel.load(Ordering::SeqCst) != CANCEL_NONE {
            return Some(Verdict::Reject);
        }
        let share = self.share();
        let Some(slot) = SendSlot::take(&share) else {
            log!("{from} 要文件 {id}，但已有多份在发送，回忙");
            return Some(Verdict::Busy(id.to_string()));
        };
        {
            // 与取消、被拒在同一把锁下判：开始发了就交给发送循环收尾
            let t = lock(&self.out_sources);
            if !t.contains_key(id) || src.serving.swap(true, Ordering::SeqCst) {
                return Some(Verdict::Reject);
            }
        }
        self.outgoing_add(id);
        self.record(&TransferRecord {
            state: TransferState::Active,
            ..src.rec.clone()
        });
        self.file_state(&src.rec, TransferState::Active, None);
        log!("向 {from} 发送文件 {id}（{} 字节）", src.size);
        Some(Verdict::File {
            id: id.to_string(),
            src,
            slot,
        })
    }

    /// 发完（或中断）之后：撤源、不再算在途、记结局。撤源、压进 out_done、记结局都在 out_sources
    /// 锁内完成，对方的取消（[`Inbox::out_rejected`]）要么在此之前被看见、要么在此之后按
    /// out_done 改记，不会落空或被完成覆盖。
    pub(super) fn finish_serve(&self, id: &str, src: &OutSource, r: Served) {
        let mut t = lock(&self.out_sources);
        // 发完最后一块后才到的对方取消：按取消收尾
        let r = match (r, src.cancel.load(Ordering::SeqCst)) {
            (Served::Done, CANCEL_PEER) => Served::Cancelled(Some(incoming::PEER_CANCELLED.into())),
            (Served::Done, CANCEL_PEER_FAILED) => Served::Failed("对方无法接收".into()),
            (r, _) => r,
        };
        if let Served::Done = r {
            let mut d = lock(&self.out_done);
            if d.len() >= RECENT_OUT_DONE {
                d.pop_front();
            }
            d.push_back((src.rec.clone(), src.peer.dev.clone()));
        }
        t.remove(id);
        self.outgoing_done(id);
        match r {
            Served::Done => self.finish_out(src, TransferState::Done, None),
            Served::Cancelled(why) => {
                self.finish_out(src, TransferState::Cancelled, why.as_deref())
            }
            Served::Failed(why) => self.finish_out(src, TransferState::Failed, Some(&why)),
        }
        drop(t);
    }

    /// 发送方收到接收方的拒绝 / 作废 / 取消：撤源并上报；正在发的交给发送循环按取消收尾。
    /// 回这个 id 是否是本机的文件源（来自别的设备的不算数，但也不再交给接收端处理）。
    pub(super) fn out_rejected(&self, from: &str, id: &str, code: &str) -> bool {
        let mut t = lock(&self.out_sources);
        let Some(src) = t.get(id).cloned() else {
            // 仍持 out_sources 锁：与 finish_serve 串行
            return self.done_then_cancelled(from, id, code);
        };
        if src.peer.dev != from {
            log!("{from} 拒绝发给 {} 的文件 {id}，不予理会", src.peer.dev);
            return true;
        }
        if src.serving.load(Ordering::SeqCst) {
            let c = if code == reason::CANCELLED {
                CANCEL_PEER
            } else {
                CANCEL_PEER_FAILED
            };
            src.cancel.store(c, Ordering::SeqCst);
            return true;
        }
        t.remove(id);
        drop(t);
        self.outgoing_done(id);
        let (state, why) = reject_meaning(code);
        self.finish_out(&src, state, Some(why));
        true
    }

    /// 已发完记了完成、接收方却在收齐前取消了（通知晚到）：改记取消，与接收方一致。
    fn done_then_cancelled(&self, from: &str, id: &str, code: &str) -> bool {
        let hit = {
            let mut d = lock(&self.out_done);
            let i = d.iter().position(|(r, dev)| r.id == id && dev == from);
            i.and_then(|i| d.remove(i))
        };
        let Some((rec, _)) = hit else {
            return false;
        };
        if code == reason::CANCELLED {
            log!("发送 {id} 已发完，但对方在收齐前取消，改记取消");
            self.record(&TransferRecord {
                state: TransferState::Cancelled,
                ..rec.clone()
            });
            self.file_state(
                &rec,
                TransferState::Cancelled,
                Some(incoming::PEER_CANCELLED),
            );
        }
        true
    }

    /// 本机取消一份发送：正在发的由发送循环在下一块前停下并告诉对方；还没开始的直接撤源并通知对方。
    /// 不是本机的文件源回 None。
    pub(super) fn cancel_out(&self, id: &str) -> Option<Result<(), String>> {
        let mut t = lock(&self.out_sources);
        let src = t.get(id).cloned()?;
        if src.serving.load(Ordering::SeqCst) {
            src.cancel.store(CANCEL_OWN, Ordering::SeqCst);
            return Some(Ok(()));
        }
        t.remove(id);
        drop(t);
        self.outgoing_done(id);
        self.finish_out(&src, TransferState::Cancelled, None);
        self.notify_bg(
            &src.peer.dev,
            Some(src.peer.addr.ip()),
            id,
            reason::CANCELLED,
        );
        Some(Ok(()))
    }

    /// 没开始发、过了时限的文件源撤掉（对方一直没来取、也没通知）；回剩下的最早时限。
    pub(super) fn expire_sources(&self, now: Instant) -> Option<Instant> {
        let gone: Vec<Arc<OutSource>> = {
            let mut t = lock(&self.out_sources);
            let ids: Vec<String> = t
                .iter()
                .filter(|(_, s)| !s.serving.load(Ordering::SeqCst) && s.until <= now)
                .map(|(k, _)| k.clone())
                .collect();
            ids.iter().filter_map(|k| t.remove(k)).collect()
        };
        for s in gone {
            self.outgoing_done(&s.rec.id);
            self.finish_out(&s, TransferState::Failed, Some("对方未响应"));
        }
        self.next_source_deadline()
    }

    pub(super) fn next_source_deadline(&self) -> Option<Instant> {
        lock(&self.out_sources)
            .values()
            .filter(|s| !s.serving.load(Ordering::SeqCst))
            .map(|s| s.until)
            .min()
    }

    /// 引擎停掉：还没开始发的源撤掉并记失败（正在发的由发送循环看到停止后收尾）。
    pub(super) fn drop_sources(&self) {
        let gone: Vec<Arc<OutSource>> = {
            let mut t = lock(&self.out_sources);
            let ids: Vec<String> = t
                .iter()
                .filter(|(_, s)| !s.serving.load(Ordering::SeqCst))
                .map(|(k, _)| k.clone())
                .collect();
            ids.iter().filter_map(|k| t.remove(k)).collect()
        };
        for s in gone {
            self.finish_out(&s, TransferState::Failed, Some("剪贴板同步已停止"));
        }
    }
}

/// 逐块读出文件源并发出：缓冲只有一块大，每块前看停止、取消与源长度；整份受 [`file_deadline`] 约束。
pub(super) fn send_file(
    ch: &mut SecureChannel,
    inbox: &Inbox,
    id: &str,
    src: &OutSource,
) -> Served {
    let size = src.size;
    let total_time = lock(&inbox.send_deadline).unwrap_or_else(|| file_deadline(size));
    ch.set_deadline(Instant::now() + total_time, CHUNK_IO_TIMEOUT);
    let mut buf = vec![0u8; (size.min(IMAGE_CHUNK as u64)) as usize];
    #[cfg(test)]
    inbox.max_file_buf.fetch_max(buf.len(), Ordering::SeqCst);
    let mut progress = Progress::new(id, size, Direction::Out);
    let mut off = 0u64;
    while off < size {
        #[cfg(test)]
        if let Some(h) = lock(&inbox.serve_hook).clone() {
            h(off, size);
        }
        if inbox.stopped.load(Ordering::SeqCst) {
            return Served::Failed("剪贴板同步已停止".into());
        }
        match src.cancel.load(Ordering::SeqCst) {
            CANCEL_OWN => {
                // 告诉对方是取消、不是断线
                let _ = ch.send(&Msg::Reject {
                    id: id.to_string(),
                    reason: reason::CANCELLED.into(),
                });
                return Served::Cancelled(None);
            }
            CANCEL_PEER => return Served::Cancelled(Some(incoming::PEER_CANCELLED.into())),
            CANCEL_PEER_FAILED => return Served::Failed("对方无法接收".into()),
            _ => {}
        }
        if let Err(why) = src.check_len() {
            log!("文件 {id} 发送中止: {why}");
            return Served::Failed(why);
        }
        let n = (size - off).min(IMAGE_CHUNK as u64) as usize;
        if let Err(e) = read_exact_at(&src.file, &mut buf[..n], off) {
            log!("文件 {id} 读取失败: {e}");
            return Served::Failed("源文件读取失败".into());
        }
        if let Err(e) = ch.send(&Msg::ImageChunk {
            id: id.to_string(),
            offset: off,
            total: size,
            bytes: buf[..n].to_vec(),
        }) {
            // 对方先通知了取消再断开：按取消
            match src.cancel.load(Ordering::SeqCst) {
                CANCEL_PEER => return Served::Cancelled(Some(incoming::PEER_CANCELLED.into())),
                CANCEL_PEER_FAILED => return Served::Failed("对方无法接收".into()),
                _ => {}
            }
            log!("文件 {id} 发送中断: {e}");
            return Served::Failed("发送中断".into());
        }
        off += n as u64;
        progress.tick(&*inbox.link, off);
        // 发着就一直算在途
        inbox.outgoing_add(id);
    }
    #[cfg(test)]
    if let Some(h) = lock(&inbox.serve_hook).clone() {
        h(size, size);
    }
    Served::Done
}
