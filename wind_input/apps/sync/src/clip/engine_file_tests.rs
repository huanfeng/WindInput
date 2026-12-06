//! 互传第二步：任意文件的流式发送、大文件待确认、拒绝 / 作废 / 取消、磁盘空间检查
//! （docs/design/sync-transfer.md §3、§4）。开关（feature `any-file`）关着时第二步的行为一律不出现。

use super::*;
use crate::testing::FakeCore;
use wind_lan::{FakeNet, FileKind, FileOffer};

/// 开关关着：任意文件的预告按第一步拒收（不回执），发送接口回 Disabled。
#[cfg(not(feature = "any-file"))]
mod off {
    use super::*;
    use crate::clip::engine::image_tests::IMG;

    fn engine() -> (ClipEngine, Arc<FakeCore>) {
        let core = Arc::new(FakeCore::default());
        let net = FakeNet::new();
        let e = ClipEngine::new(
            "pc-b".into(),
            &Dek::generate(),
            IMG,
            Box::new(net.node()),
            core.clone(),
        );
        (e, core)
    }

    #[test]
    fn file_offer_is_rejected_without_ack() {
        let (mut e, core) = engine();
        let r = e.on_inbound(
            "pc-a",
            Msg::FileOffer(FileOffer {
                id: "pc-a-1-0001".into(),
                from: "pc-a".into(),
                ts: 1,
                name: "a.zip".into(),
                size: 10,
                mime: "application/zip".into(),
                kind: FileKind::File,
                thumb_png: Vec::new(),
            }),
        );
        assert_eq!(r, None);
        assert!(core.sent.lock().unwrap().is_empty());
    }

    #[test]
    fn send_file_is_disabled() {
        let (e, _core) = engine();
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("a.bin");
        std::fs::write(&p, b"abc").unwrap();
        let r = e.send_to(
            "x",
            SendWhat::File {
                source: FileSource::Path(p),
                name: "a.bin".into(),
            },
        );
        assert_eq!(r, Err(SendError::Disabled));
    }

    #[test]
    fn reject_message_is_ignored() {
        let (mut e, core) = engine();
        let r = e.on_inbound(
            "pc-a",
            Msg::Reject {
                id: "pc-b-1-0001".into(),
                reason: "rejected".into(),
            },
        );
        assert_eq!(r, None);
        assert!(core.sent.lock().unwrap().is_empty());
    }
}

#[cfg(feature = "any-file")]
mod on {
    use super::*;
    use crate::clip::engine::image_tests::{IMG, share_in};
    use crate::clip::engine::send_to_tests::{key_of, wait_peers, wait_until};
    use crate::transfer::record::{Direction, TransferLog, TransferRecord};
    use std::path::{Path, PathBuf};
    use wind_sync_ipc::TransferState;

    struct FNode {
        e: ClipEngine,
        core: Arc<FakeCore>,
        root: tempfile::TempDir,
        recv: PathBuf,
        log: PathBuf,
        _img: tempfile::TempDir,
    }

    const MB: u64 = 1 << 20;

    fn settings(auto_mb: u32, max_mb: u32) -> ClipSettings {
        ClipSettings {
            auto_accept_mb: auto_mb,
            file_max_mb: max_mb,
            ..IMG
        }
    }

    fn fnode(net: &FakeNet, dev: &str, dek: &Dek, s: ClipSettings) -> FNode {
        let core = Arc::new(FakeCore::default());
        let mut e = ClipEngine::new(dev.into(), dek, s, Box::new(net.node()), core.clone());
        let img = tempfile::tempdir().unwrap();
        e.set_image_share(share_in(&img));
        let root = tempfile::tempdir().unwrap();
        let recv = root.path().join("recv");
        let log = root.path().join("log.jsonl");
        e.set_transfer(Some(recv.clone()), Some(log.clone()));
        // 剩余空间默认按充足算（不依赖测试机磁盘）
        e.set_space_fn(Arc::new(|_| Some(1 << 50)));
        FNode {
            e,
            core,
            root,
            recv,
            log,
            _img: img,
        }
    }

    fn pair_with(net: &FakeNet, sa: ClipSettings, sb: ClipSettings) -> (FNode, FNode) {
        let dek = Dek::generate();
        let a = fnode(net, "pc-a", &dek, sa);
        let b = fnode(net, "pc-b", &dek, sb);
        wait_peers(&a.e, 1);
        wait_peers(&b.e, 1);
        (a, b)
    }

    /// 可复现的伪随机内容。
    fn noise(len: usize, seed: u64) -> Vec<u8> {
        let mut x = seed | 1;
        (0..len)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                x as u8
            })
            .collect()
    }

    fn make_file(n: &FNode, name: &str, len: usize) -> (PathBuf, Vec<u8>) {
        let p = n.root.path().join(name);
        let body = noise(len, len as u64 + name.len() as u64);
        std::fs::write(&p, &body).unwrap();
        (p, body)
    }

    fn send(a: &FNode, p: &Path) -> Result<String, SendError> {
        let key = key_of(&a.e, "pc-b");
        a.e.sender().send_to_id(
            &key,
            SendWhat::File {
                source: FileSource::Path(p.to_path_buf()),
                name: p.file_name().unwrap().to_string_lossy().into_owned(),
            },
        )
    }

    fn sent(n: &FNode) -> Vec<FromSync> {
        n.core.sent.lock().unwrap().clone()
    }

    fn states(n: &FNode, id: &str) -> Vec<(TransferState, Option<String>)> {
        sent(n)
            .into_iter()
            .filter_map(|m| match m {
                FromSync::TransferState {
                    id: i,
                    state,
                    reason,
                    ..
                } if i == id => Some((state, reason)),
                _ => None,
            })
            .collect()
    }

    fn last_state(n: &FNode, id: &str) -> Option<(TransferState, Option<String>)> {
        states(n, id).pop()
    }

    fn wait_state(n: &FNode, id: &str, s: TransferState) -> Option<String> {
        wait_until(&format!("{id} 到 {s:?}"), || {
            states(n, id).iter().any(|(x, _)| *x == s)
        });
        states(n, id)
            .into_iter()
            .find(|(x, _)| *x == s)
            .and_then(|(_, r)| r)
    }

    fn pendings(n: &FNode) -> Vec<(String, u64, String)> {
        sent(n)
            .into_iter()
            .filter_map(|m| match m {
                FromSync::TransferPending { id, size, name, .. } => Some((id, size, name)),
                _ => None,
            })
            .collect()
    }

    fn progress(n: &FNode, id: &str) -> Vec<(u64, u64, Direction)> {
        sent(n)
            .into_iter()
            .filter_map(|m| match m {
                FromSync::TransferProgress {
                    id: i,
                    done,
                    total,
                    dir,
                } if i == id => Some((done, total, dir)),
                _ => None,
            })
            .collect()
    }

    fn files(dir: &Path) -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir(dir)
            .map(|r| {
                r.flatten()
                    .map(|e| e.file_name().to_string_lossy().into_owned())
                    .collect()
            })
            .unwrap_or_default();
        v.sort();
        v
    }

    fn record(n: &FNode, id: &str) -> Option<TransferRecord> {
        n.e.flush_records();
        TransferLog::open(n.log.clone())
            .list(now_ms())
            .into_iter()
            .find(|r| r.id == id)
    }

    fn wait_record(n: &FNode, id: &str, s: TransferState) -> TransferRecord {
        wait_until(&format!("记录 {id} 为 {s:?}"), || {
            record(n, id).is_some_and(|r| r.state == s)
        });
        record(n, id).unwrap()
    }

    fn sources(n: &FNode) -> usize {
        lock(&n.e.inbox.out_sources).len()
    }

    /// 直接向 `b` 注入一条任意文件预告（发送端没有对应的源）。
    fn inject(b: &mut FNode, id: &str, size: u64) -> Option<Msg> {
        inject_from(b, "pc-a", id, size)
    }

    fn inject_from(b: &mut FNode, from: &str, id: &str, size: u64) -> Option<Msg> {
        b.e.on_inbound(
            from,
            Msg::FileOffer(FileOffer {
                id: id.into(),
                from: from.into(),
                ts: 1,
                name: format!("{id}.zip"),
                size,
                mime: "application/octet-stream".into(),
                kind: FileKind::File,
                thumb_png: Vec::new(),
            }),
        )
    }

    /// 每块发出前歇一下（好在中途取消、截断）。
    fn slow_serve(a: &FNode, pause: Duration) {
        a.e.set_serve_hook(Arc::new(move |_, _| std::thread::sleep(pause)));
    }

    #[test]
    fn ten_mb_file_streams_in_chunks_and_lands_intact() {
        let net = FakeNet::new();
        let (a, b) = pair_with(&net, settings(20, 2048), settings(20, 2048));
        let (p, body) = make_file(&a, "数据.tar.gz", 10 * MB as usize);
        let id = send(&a, &p).unwrap();
        wait_state(&b, &id, TransferState::Done);
        wait_state(&a, &id, TransferState::Done);
        let got = files(&b.recv);
        // 任意文件保留原扩展名（清洗后），不进剪贴板
        assert_eq!(got, ["数据.tar.gz"]);
        assert_eq!(std::fs::read(b.recv.join(&got[0])).unwrap(), body);
        // 发送端只用一块的缓冲读源文件
        let buf = a.e.inbox.max_file_buf.load(Ordering::SeqCst);
        assert!(buf > 0 && buf <= IMAGE_CHUNK, "{buf}");
        // 两个方向都报进度，最后一条恰为总量
        for (n, d) in [(&a, Direction::Out), (&b, Direction::In)] {
            let p = progress(n, &id);
            assert!(!p.is_empty());
            assert!(p.iter().all(|x| x.1 == body.len() as u64 && x.2 == d));
            assert_eq!(p.last().unwrap().0, body.len() as u64);
        }
        // 没有经过确认
        assert!(pendings(&b).is_empty());
        let ra = wait_record(&a, &id, TransferState::Done);
        let rb = wait_record(&b, &id, TransferState::Done);
        assert_eq!((ra.dir, rb.dir), (Direction::Out, Direction::In));
        assert_eq!(ra.size, body.len() as u64);
        assert_eq!(PathBuf::from(&rb.path), b.recv.join(&got[0]));
        // 文件源已撤（句柄释放），不再算在途
        wait_until("源撤销", || sources(&a) == 0);
        assert_eq!(a.e.pending_outgoing(), 0);
        // 收妥提示照常
        assert!(sent(&b).iter().any(|m| matches!(
            m,
            FromSync::TransferDone {
                kind: TransferKind::File,
                ..
            }
        )));
    }

    /// 状态事件每次都带名字、大小、对端与方向。
    fn state_meta(n: &FNode, id: &str) -> Vec<(String, u64, String, Direction)> {
        sent(n)
            .into_iter()
            .filter_map(|m| match m {
                FromSync::TransferState {
                    id: i,
                    name,
                    size,
                    peer,
                    dir,
                    ..
                } if i == id => Some((name, size, peer, dir)),
                _ => None,
            })
            .collect()
    }

    fn risky_of(n: &FNode, id: &str) -> Option<bool> {
        sent(n).into_iter().find_map(|m| match m {
            FromSync::TransferPending { id: i, risky, .. } if i == id => Some(risky),
            _ => None,
        })
    }

    #[test]
    fn state_events_carry_name_size_peer_and_direction() {
        let net = FakeNet::new();
        let (a, b) = pair_with(&net, settings(20, 2048), settings(20, 2048));
        let (p, body) = make_file(&a, "说明.pdf", 3000);
        let id = send(&a, &p).unwrap();
        wait_state(&b, &id, TransferState::Done);
        wait_state(&a, &id, TransferState::Done);
        let size = body.len() as u64;
        // 自动接收的没有待确认事件，状态事件里就有界面要的全部
        assert!(pendings(&b).is_empty());
        let mb = state_meta(&b, &id);
        assert!(mb.len() >= 2, "{mb:?}");
        assert!(
            mb.iter()
                .all(|m| *m == ("说明.pdf".into(), size, "pc-a".into(), Direction::In))
        );
        let ma = state_meta(&a, &id);
        assert!(ma.len() >= 2, "{ma:?}");
        assert!(
            ma.iter()
                .all(|m| *m == ("说明.pdf".into(), size, "pc-b".into(), Direction::Out))
        );
    }

    #[test]
    fn risky_extension_always_waits_for_accept() {
        let net = FakeNet::new();
        let (a, b) = pair_with(&net, settings(20, 2048), settings(20, 2048));
        let (exe, body) = make_file(&a, "a.EXE", 1024);
        let id = send(&a, &exe).unwrap();
        wait_until("待确认", || pendings(&b).len() == 1);
        assert_eq!(risky_of(&b, &id), Some(true));
        // 待确认带对端设备号（服务端按它限频拉起）
        let key = sent(&b).into_iter().find_map(|m| match m {
            FromSync::TransferPending {
                id: i, from_key, ..
            } if i == id => Some(from_key),
            _ => None,
        });
        assert_eq!(key.as_deref(), Some("pc-a"));
        std::thread::sleep(Duration::from_millis(200));
        assert!(files(&b.recv).is_empty());
        // 普通扩展名照常自动接收
        let (txt, _) = make_file(&a, "a.txt", 1024);
        let id2 = send(&a, &txt).unwrap();
        wait_state(&b, &id2, TransferState::Done);
        assert_eq!(risky_of(&b, &id2), None);
        assert_eq!(files(&b.recv), ["a.txt"]);
        // 确认后照常收下，名字不改
        b.e.sender().transfer_accept(&id).unwrap();
        wait_state(&b, &id, TransferState::Done);
        assert_eq!(std::fs::read(b.recv.join("a.EXE")).unwrap(), body);
    }

    #[test]
    fn large_ordinary_file_pending_is_not_risky() {
        let net = FakeNet::new();
        let (a, b) = pair_with(&net, settings(20, 2048), settings(1, 2048));
        let (p, _) = make_file(&a, "b.zip", 2 * MB as usize);
        let id = send(&a, &p).unwrap();
        wait_until("待确认", || pendings(&b).len() == 1);
        assert_eq!(risky_of(&b, &id), Some(false));
    }

    #[test]
    fn record_ts_stays_at_start_time() {
        let net = FakeNet::new();
        let (a, b) = pair_with(&net, settings(20, 2048), settings(1, 2048));
        let (p, _) = make_file(&a, "big.bin", 2 * MB as usize);
        let id = send(&a, &p).unwrap();
        wait_until("待确认", || pendings(&b).len() == 1);
        let r0 = wait_record(&b, &id, TransferState::Pending);
        let s0 = wait_record(&a, &id, TransferState::Pending);
        std::thread::sleep(Duration::from_millis(20));
        b.e.sender().transfer_accept(&id).unwrap();
        let r1 = wait_record(&b, &id, TransferState::Done);
        let s1 = wait_record(&a, &id, TransferState::Done);
        assert_eq!(r0.ts, r1.ts);
        assert_eq!(s0.ts, s1.ts);
    }

    #[test]
    fn over_auto_accept_waits_for_accept_then_completes() {
        let net = FakeNet::new();
        let (a, b) = pair_with(&net, settings(20, 2048), settings(1, 2048));
        let (p, body) = make_file(&a, "视频.mp4", 5 * MB as usize);
        let t = Instant::now();
        let id = send(&a, &p).unwrap();
        // 回执不等用户确认
        assert!(t.elapsed() < Duration::from_secs(3));
        wait_until("待确认", || pendings(&b).len() == 1);
        let (pid, size, name) = pendings(&b).remove(0);
        assert_eq!(
            (pid.as_str(), size, name.as_str()),
            (id.as_str(), body.len() as u64, "视频.mp4")
        );
        std::thread::sleep(Duration::from_millis(200));
        // 确认前不取数、不建文件
        assert!(files(&b.recv).is_empty());
        assert_eq!(a.e.pending_outgoing(), 1);
        assert_eq!(
            wait_record(&b, &id, TransferState::Pending).dir,
            Direction::In
        );
        b.e.sender().transfer_accept(&id).unwrap();
        wait_state(&b, &id, TransferState::Done);
        assert_eq!(std::fs::read(b.recv.join("视频.mp4")).unwrap(), body);
        wait_state(&a, &id, TransferState::Done);
        // 已处理的再接受报错
        assert!(b.e.sender().transfer_accept(&id).is_err());
    }

    #[test]
    fn reject_reaches_sender_and_releases_source() {
        let net = FakeNet::new();
        let (a, b) = pair_with(&net, settings(20, 2048), settings(1, 2048));
        let (p, _) = make_file(&a, "x.iso", 3 * MB as usize);
        let id = send(&a, &p).unwrap();
        wait_until("待确认", || pendings(&b).len() == 1);
        assert_eq!(sources(&a), 1);
        b.e.sender().transfer_reject(&id).unwrap();
        let why = wait_state(&a, &id, TransferState::Rejected);
        assert_eq!(why.as_deref(), Some("对方已拒绝"));
        assert_eq!(sources(&a), 0);
        assert_eq!(a.e.pending_outgoing(), 0);
        assert_eq!(last_state(&b, &id).unwrap().0, TransferState::Rejected);
        wait_record(&a, &id, TransferState::Rejected);
        wait_record(&b, &id, TransferState::Rejected);
        assert!(files(&b.recv).is_empty());
        // 拒过的不能再接受
        assert!(b.e.sender().transfer_accept(&id).is_err());
    }

    #[test]
    fn pending_expires_and_late_accept_fails() {
        let net = FakeNet::new();
        let (a, b) = pair_with(&net, settings(20, 2048), settings(1, 2048));
        b.e.set_pending_ttl(Duration::from_millis(300));
        let (p, _) = make_file(&a, "y.bin", 2 * MB as usize);
        let id = send(&a, &p).unwrap();
        wait_until("待确认", || pendings(&b).len() == 1);
        // 到期：接收方作废，发送方得知对方未响应
        let why_b = wait_state(&b, &id, TransferState::Rejected);
        assert_eq!(why_b.as_deref(), Some("已过期"));
        let why_a = wait_state(&a, &id, TransferState::Rejected);
        assert_eq!(why_a.as_deref(), Some("对方未响应"));
        assert_eq!(sources(&a), 0);
        // 过期后再接受：失败、提示已过期、不建文件
        let e = b.e.sender().transfer_accept(&id).unwrap_err();
        assert!(e.contains("已过期"), "{e}");
        assert_eq!(
            last_state(&b, &id),
            Some((TransferState::Failed, Some("已过期".into())))
        );
        std::thread::sleep(Duration::from_millis(200));
        assert!(files(&b.recv).is_empty());
        wait_record(&b, &id, TransferState::Rejected);
        wait_record(&a, &id, TransferState::Rejected);
    }

    #[test]
    fn accept_checks_expiry_even_if_timer_is_late() {
        let net = FakeNet::new();
        let (a, b) = pair_with(&net, settings(20, 2048), settings(1, 2048));
        b.e.pause_expiry_timer();
        b.e.set_pending_ttl(Duration::from_millis(100));
        let (p, _) = make_file(&a, "late.bin", 2 * MB as usize);
        let id = send(&a, &p).unwrap();
        wait_until("待确认", || pendings(&b).len() == 1);
        std::thread::sleep(Duration::from_millis(200));
        let e = b.e.sender().transfer_accept(&id).unwrap_err();
        assert!(e.contains("已过期"), "{e}");
        // 作废照常告诉发送方
        let why = wait_state(&a, &id, TransferState::Rejected);
        assert_eq!(why.as_deref(), Some("对方未响应"));
        std::thread::sleep(Duration::from_millis(200));
        assert!(files(&b.recv).is_empty());
    }

    #[test]
    fn unanswered_source_expires_on_sender() {
        let net = FakeNet::new();
        let (a, b) = pair_with(&net, settings(20, 2048), settings(1, 2048));
        a.e.set_pending_ttl(Duration::from_millis(200));
        let (p, _) = make_file(&a, "z.bin", 2 * MB as usize);
        let id = send(&a, &p).unwrap();
        // 接收方的 5 分钟还没到、也不通知：发送方自己按时撤源
        wait_until("待确认", || pendings(&b).len() == 1);
        let why = wait_state(&a, &id, TransferState::Failed);
        assert_eq!(why.as_deref(), Some("对方未响应"));
        assert_eq!(sources(&a), 0);
        assert_eq!(a.e.pending_outgoing(), 0);
    }

    fn truncated_or_deleted(delete: bool) {
        let net = FakeNet::new();
        let (a, b) = pair_with(&net, settings(20, 2048), settings(20, 2048));
        let (p, _) = make_file(&a, "t.bin", 6 * MB as usize);
        let p2 = p.clone();
        a.e.set_serve_hook(Arc::new(move |off, _| {
            if off == 2 * MB {
                if delete {
                    std::fs::remove_file(&p2).unwrap();
                } else {
                    std::fs::OpenOptions::new()
                        .write(true)
                        .open(&p2)
                        .unwrap()
                        .set_len(3 * MB)
                        .unwrap();
                }
            }
        }));
        let id = send(&a, &p).unwrap();
        wait_state(&a, &id, TransferState::Failed);
        wait_state(&b, &id, TransferState::Failed);
        std::thread::sleep(Duration::from_millis(100));
        assert!(files(&b.recv).is_empty(), "{:?}", files(&b.recv));
        assert_eq!(sources(&a), 0);
        assert_eq!(a.e.pending_outgoing(), 0);
        wait_record(&a, &id, TransferState::Failed);
        wait_record(&b, &id, TransferState::Failed);
        // 接收方收到的不超过截断前的量
        let p = progress(&b, &id);
        assert!(p.iter().all(|x| x.0 <= 3 * MB), "{p:?}");
    }

    #[test]
    fn source_truncated_midway_fails_both_sides() {
        truncated_or_deleted(false);
    }

    #[test]
    fn source_deleted_midway_fails_both_sides() {
        truncated_or_deleted(true);
    }

    #[test]
    fn receiver_cancel_midway_both_cancelled() {
        let net = FakeNet::new();
        let (a, b) = pair_with(&net, settings(20, 2048), settings(20, 2048));
        slow_serve(&a, Duration::from_millis(100));
        let (p, _) = make_file(&a, "c.bin", 10 * MB as usize);
        let id = send(&a, &p).unwrap();
        wait_until("开始收", || !progress(&b, &id).is_empty());
        b.e.sender().transfer_cancel(&id).unwrap();
        assert_eq!(wait_state(&b, &id, TransferState::Cancelled), None);
        let why = wait_state(&a, &id, TransferState::Cancelled);
        assert_eq!(why.as_deref(), Some("对方已取消"));
        std::thread::sleep(Duration::from_millis(100));
        assert!(files(&b.recv).is_empty(), "{:?}", files(&b.recv));
        assert_eq!(sources(&a), 0);
        assert_eq!(a.e.pending_outgoing(), 0);
        wait_record(&a, &id, TransferState::Cancelled);
        wait_record(&b, &id, TransferState::Cancelled);
        assert!(!states(&b, &id).iter().any(|s| s.0 == TransferState::Failed));
        assert!(!states(&a, &id).iter().any(|s| s.0 == TransferState::Failed));
    }

    #[test]
    fn sender_cancel_midway_both_cancelled() {
        let net = FakeNet::new();
        let (a, b) = pair_with(&net, settings(20, 2048), settings(20, 2048));
        slow_serve(&a, Duration::from_millis(100));
        let (p, _) = make_file(&a, "d.bin", 10 * MB as usize);
        let id = send(&a, &p).unwrap();
        wait_until("开始发", || !progress(&a, &id).is_empty());
        a.e.sender().transfer_cancel(&id).unwrap();
        assert_eq!(wait_state(&a, &id, TransferState::Cancelled), None);
        let why = wait_state(&b, &id, TransferState::Cancelled);
        assert_eq!(why.as_deref(), Some("对方已取消"));
        std::thread::sleep(Duration::from_millis(100));
        assert!(files(&b.recv).is_empty(), "{:?}", files(&b.recv));
        assert_eq!(sources(&a), 0);
        assert_eq!(a.e.pending_outgoing(), 0);
        wait_record(&a, &id, TransferState::Cancelled);
        wait_record(&b, &id, TransferState::Cancelled);
    }

    #[test]
    fn sender_cancel_before_accept_clears_pending() {
        let net = FakeNet::new();
        let (a, b) = pair_with(&net, settings(20, 2048), settings(1, 2048));
        let (p, _) = make_file(&a, "e.bin", 2 * MB as usize);
        let id = send(&a, &p).unwrap();
        wait_until("待确认", || pendings(&b).len() == 1);
        a.e.sender().transfer_cancel(&id).unwrap();
        assert_eq!(last_state(&a, &id).unwrap().0, TransferState::Cancelled);
        assert_eq!(sources(&a), 0);
        let why = wait_state(&b, &id, TransferState::Cancelled);
        assert_eq!(why.as_deref(), Some("对方已取消"));
        let e = b.e.sender().transfer_accept(&id).unwrap_err();
        assert!(!e.is_empty());
        wait_record(&a, &id, TransferState::Cancelled);
        wait_record(&b, &id, TransferState::Cancelled);
        assert!(files(&b.recv).is_empty());
    }

    #[test]
    fn sender_gone_before_accept_fails_on_accept() {
        let net = FakeNet::new();
        let (a, b) = pair_with(&net, settings(20, 2048), settings(1, 2048));
        let (p, _) = make_file(&a, "f.bin", 2 * MB as usize);
        let id = send(&a, &p).unwrap();
        wait_until("待确认", || pendings(&b).len() == 1);
        drop(a);
        wait_peers(&b.e, 0);
        b.e.sender().transfer_accept(&id).unwrap();
        wait_state(&b, &id, TransferState::Failed);
        assert!(files(&b.recv).is_empty());
        wait_record(&b, &id, TransferState::Failed);
    }

    #[test]
    fn low_disk_refuses_offer_with_busy() {
        let net = FakeNet::new();
        let (a, b) = pair_with(&net, settings(20, 2048), settings(20, 2048));
        // 剩余正好差 1 字节
        let size = 2 * MB;
        b.e.set_space_fn(Arc::new(move |_| {
            Some(size + crate::transfer::space::SPACE_MARGIN - 1)
        }));
        let (p, _) = make_file(&a, "g.bin", size as usize);
        let t = Instant::now();
        assert_eq!(send(&a, &p), Err(SendError::Failed));
        assert!(t.elapsed() < Duration::from_secs(3));
        assert_eq!(sources(&a), 0);
        assert_eq!(a.e.pending_outgoing(), 0);
        let failed: Vec<String> = sent(&b)
            .into_iter()
            .filter_map(|m| match m {
                FromSync::TransferFailed { reason, .. } => Some(reason),
                _ => None,
            })
            .collect();
        assert_eq!(failed, ["磁盘空间不足"]);
        assert!(pendings(&b).is_empty());
    }

    /// 手机按两份大小查磁盘（私有副本 + 转存副本）：差 1 字节回忙，正好够则收下。
    #[test]
    fn space_copies_doubles_the_need() {
        let net = FakeNet::new();
        let (a, b) = pair_with(&net, settings(20, 2048), settings(20, 2048));
        b.e.set_space_copies(2);
        let size = 2 * MB;
        let need = 2 * size + crate::transfer::space::SPACE_MARGIN;
        b.e.set_space_fn(Arc::new(move |_| Some(need - 1)));
        let (p, _) = make_file(&a, "c2.bin", size as usize);
        assert_eq!(send(&a, &p), Err(SendError::Failed));
        b.e.set_space_fn(Arc::new(move |_| Some(need)));
        let (p, _) = make_file(&a, "c3.bin", size as usize);
        let id = send(&a, &p).unwrap();
        wait_record(&b, &id, TransferState::Done);
    }

    #[test]
    fn low_disk_at_accept_fails() {
        let net = FakeNet::new();
        let (a, b) = pair_with(&net, settings(20, 2048), settings(1, 2048));
        let (p, _) = make_file(&a, "h.bin", 2 * MB as usize);
        let id = send(&a, &p).unwrap();
        wait_until("待确认", || pendings(&b).len() == 1);
        b.e.set_space_fn(Arc::new(|_| Some(0)));
        let e = b.e.sender().transfer_accept(&id).unwrap_err();
        assert!(e.contains("磁盘空间不足"), "{e}");
        assert_eq!(
            last_state(&b, &id),
            Some((TransferState::Failed, Some("磁盘空间不足".into())))
        );
        // 发送方得知、撤源，两边都记失败
        wait_until("发送方撤源", || sources(&a) == 0);
        assert_eq!(
            last_state(&a, &id),
            Some((TransferState::Failed, Some("对方磁盘空间不足".into())))
        );
        wait_record(&a, &id, TransferState::Failed);
        wait_record(&b, &id, TransferState::Failed);
        assert!(files(&b.recv).is_empty());
    }

    #[test]
    fn low_disk_right_before_fetch_fails() {
        let net = FakeNet::new();
        let (a, b) = pair_with(&net, settings(20, 2048), settings(1, 2048));
        let (p, _) = make_file(&a, "i.bin", 2 * MB as usize);
        let id = send(&a, &p).unwrap();
        wait_until("待确认", || pendings(&b).len() == 1);
        // 确认时还够，开始取之前不够了
        let calls = Arc::new(AtomicUsize::new(0));
        let c2 = calls.clone();
        b.e.set_space_fn(Arc::new(move |_| {
            (c2.fetch_add(1, Ordering::SeqCst) == 0)
                .then_some(1 << 50)
                .or(Some(0))
        }));
        b.e.sender().transfer_accept(&id).unwrap();
        let why = wait_state(&b, &id, TransferState::Failed);
        assert_eq!(why.as_deref(), Some("磁盘空间不足"));
        assert!(files(&b.recv).is_empty());
        // 取数还没开始：发送方经通知撤源、记失败
        let why = wait_state(&a, &id, TransferState::Failed);
        assert_eq!(why.as_deref(), Some("对方磁盘空间不足"));
        assert_eq!(sources(&a), 0);
        assert_eq!(a.e.pending_outgoing(), 0);
        wait_record(&a, &id, TransferState::Failed);
        wait_record(&b, &id, TransferState::Failed);
    }

    #[cfg(unix)]
    #[test]
    fn part_file_create_failure_tells_sender() {
        use std::os::unix::fs::PermissionsExt;
        let net = FakeNet::new();
        let (a, b) = pair_with(&net, settings(20, 2048), settings(1, 2048));
        let (p, _) = make_file(&a, "ro.bin", 2 * MB as usize);
        let id = send(&a, &p).unwrap();
        wait_until("待确认", || pendings(&b).len() == 1);
        // 接收目录只读：建 .qfpart 失败
        std::fs::set_permissions(&b.recv, std::fs::Permissions::from_mode(0o555)).unwrap();
        b.e.sender().transfer_accept(&id).unwrap();
        wait_state(&b, &id, TransferState::Failed);
        let why = wait_state(&a, &id, TransferState::Failed);
        std::fs::set_permissions(&b.recv, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(why.as_deref(), Some("对方无法接收"));
        assert_eq!(sources(&a), 0);
        wait_record(&a, &id, TransferState::Failed);
        wait_record(&b, &id, TransferState::Failed);
        assert!(files(&b.recv).is_empty());
    }

    #[test]
    fn engine_stop_with_pending_tells_sender() {
        let net = FakeNet::new();
        let (a, b) = pair_with(&net, settings(20, 2048), settings(1, 2048));
        let (p, _) = make_file(&a, "stop.bin", 2 * MB as usize);
        let id = send(&a, &p).unwrap();
        wait_until("待确认", || pendings(&b).len() == 1);
        let core_b = b.core.clone();
        drop(b.e);
        assert!(core_b.sent.lock().unwrap().iter().any(|m| matches!(
            m,
            FromSync::TransferState { id: i, state: TransferState::Failed, .. } if *i == id
        )));
        let why = wait_state(&a, &id, TransferState::Failed);
        assert_eq!(why.as_deref(), Some("对方无法接收"));
        assert_eq!(sources(&a), 0);
        wait_record(&a, &id, TransferState::Failed);
    }

    /// 大文件慢慢收的同时：第一步的文本照常及时收；第二个大文件的接受被拒、仍待确认，第一个收完再接受即可。
    #[test]
    fn big_file_has_its_own_thread_and_one_at_a_time() {
        let net = FakeNet::new();
        let (a, b) = pair_with(&net, settings(20, 2048), settings(1, 2048));
        slow_serve(&a, Duration::from_millis(150));
        let (p1, body1) = make_file(&a, "big1.bin", 6 * MB as usize);
        let (p2, body2) = make_file(&a, "big2.bin", 2 * MB as usize);
        let id1 = send(&a, &p1).unwrap();
        let id2 = send(&a, &p2).unwrap();
        wait_until("待确认", || pendings(&b).len() == 2);
        b.e.sender().transfer_accept(&id1).unwrap();
        wait_until("开始收", || !progress(&b, &id1).is_empty());
        // 第二份大文件：拒绝接受但保留待确认，不告诉发送方
        let e = b.e.sender().transfer_accept(&id2).unwrap_err();
        assert_eq!(e, "已有文件在传输，请稍后再接受");
        assert!(
            lock(&b.e.inbox.pending_in)
                .iter()
                .any(|x| x.inc.rec.id == id2)
        );
        assert_eq!(sources(&a), 2);
        assert!(states(&b, &id2).is_empty());
        // 文本走第一步那条线程，及时收妥
        let key = key_of(&a.e, "pc-b");
        let t = Instant::now();
        assert_eq!(
            a.e.send_to(&key, SendWhat::Text("插队的一句".into())),
            Ok(())
        );
        wait_until("文本收妥", || {
            sent(&b).iter().any(|m| {
                matches!(
                    m,
                    FromSync::TransferDone {
                        kind: TransferKind::Text,
                        ..
                    }
                )
            })
        });
        assert!(t.elapsed() < Duration::from_secs(2), "{:?}", t.elapsed());
        assert!(states(&b, &id1).iter().all(|s| s.0 != TransferState::Done));
        wait_state(&b, &id1, TransferState::Done);
        // 第一份收完：第二份可以接受了
        wait_until("名额放开", || lock(&b.e.inbox.big_file).is_none());
        b.e.sender().transfer_accept(&id2).unwrap();
        wait_state(&b, &id2, TransferState::Done);
        assert_eq!(std::fs::read(b.recv.join("big1.bin")).unwrap(), body1);
        assert_eq!(std::fs::read(b.recv.join("big2.bin")).unwrap(), body2);
    }

    /// 两份预告的检查同时卡着，互不误判（不再有全局「上一次还没返回」）。
    #[test]
    fn concurrent_offer_checks_do_not_misjudge_each_other() {
        let net = FakeNet::new();
        let (_a, b) = pair_with(&net, settings(20, 2048), settings(1, 2048));
        *lock(&b.e.inbox.dir_check) = Arc::new(|d: &Path| {
            std::thread::sleep(Duration::from_millis(400));
            std::fs::create_dir_all(d).is_ok()
        });
        let hs: Vec<_> = ["pc-a-1-0001", "pc-c-1-0001"]
            .into_iter()
            .map(|id| {
                let inbox = b.e.inbox.clone();
                std::thread::spawn(move || {
                    let from = &id[..4];
                    let v = inbox.handle(
                        from,
                        None,
                        Msg::FileOffer(FileOffer {
                            id: id.into(),
                            from: from.into(),
                            ts: 1,
                            name: "x.zip".into(),
                            size: 2 * MB,
                            mime: "application/octet-stream".into(),
                            kind: FileKind::File,
                            thumb_png: Vec::new(),
                        }),
                    );
                    matches!(v, Verdict::Reply(Msg::Ack { .. }))
                })
            })
            .collect();
        for h in hs {
            assert!(h.join().unwrap());
        }
        assert_eq!(pendings(&b).len(), 2);
    }

    /// 接受时磁盘检查没查成（卡住超时）：保留待确认，稍后可再接受。
    #[test]
    fn accept_with_unknown_disk_keeps_pending() {
        let net = FakeNet::new();
        let (a, b) = pair_with(&net, settings(20, 2048), settings(1, 2048));
        let (p, body) = make_file(&a, "u.bin", 2 * MB as usize);
        let id = send(&a, &p).unwrap();
        wait_until("待确认", || pendings(&b).len() == 1);
        b.e.set_space_fn(Arc::new(|_| {
            std::thread::sleep(Duration::from_secs(3));
            Some(1 << 50)
        }));
        let e = b.e.sender().transfer_accept(&id).unwrap_err();
        assert_eq!(e, "暂时无法检查磁盘，请稍后再试");
        assert!(
            lock(&b.e.inbox.pending_in)
                .iter()
                .any(|x| x.inc.rec.id == id)
        );
        assert!(states(&b, &id).is_empty());
        assert_eq!(sources(&a), 1);
        b.e.set_space_fn(Arc::new(|_| Some(1 << 50)));
        b.e.sender().transfer_accept(&id).unwrap();
        wait_state(&b, &id, TransferState::Done);
        assert_eq!(std::fs::read(b.recv.join("u.bin")).unwrap(), body);
    }

    /// 同时挂着的检查到上限：再来的直接按没查成，不再起线程。
    #[test]
    fn hung_checks_are_capped() {
        let net = FakeNet::new();
        let (_a, b) = pair_with(&net, settings(20, 2048), settings(20, 2048));
        let hs: Vec<_> = (0..incoming::MAX_CHECKS)
            .map(|_| {
                let inbox = b.e.inbox.clone();
                std::thread::spawn(move || {
                    inbox.bounded("测", || {
                        std::thread::sleep(Duration::from_secs(3));
                        true
                    })
                })
            })
            .collect();
        wait_until("检查都挂上", || {
            b.e.inbox.checks.load(Ordering::SeqCst) == incoming::MAX_CHECKS
        });
        let t = Instant::now();
        assert_eq!(b.e.inbox.bounded("测", || true), None);
        assert!(t.elapsed() < Duration::from_millis(300));
        for h in hs {
            assert_eq!(h.join().unwrap(), None);
        }
    }

    /// 收齐最后一块、改成最终名之前取消：取消赢，不留文件。
    #[test]
    fn cancel_right_before_rename_wins() {
        let net = FakeNet::new();
        let (a, b) = pair_with(&net, settings(20, 2048), settings(20, 2048));
        let size = 3 * MB;
        let inbox_a = a.e.inbox.clone();
        let inbox_b = b.e.inbox.clone();
        // 发最后一块之前只置接收方的取消标记（不通知、不断开）：最后一块照常到，改名前那一下要拦住
        a.e.set_serve_hook(Arc::new(move |off, total| {
            if off + MB >= total {
                let id = lock(&inbox_a.out_sources).keys().next().cloned();
                if let Some(c) = id.and_then(|id| lock(&inbox_b.receiving).get(&id).cloned()) {
                    c.set_cancel_flag();
                }
            }
        }));
        let (p, _) = make_file(&a, "last.bin", size as usize);
        let id = send(&a, &p).unwrap();
        wait_state(&b, &id, TransferState::Cancelled);
        std::thread::sleep(Duration::from_millis(200));
        assert!(files(&b.recv).is_empty(), "{:?}", files(&b.recv));
        assert!(!states(&b, &id).iter().any(|s| s.0 == TransferState::Done));
    }

    /// 已作废 / 已处理的 id 再操作：只第一次发事件，之后回「已处理」、不再发。
    #[test]
    fn repeated_ops_on_handled_ids_are_quiet() {
        let net = FakeNet::new();
        let (a, b) = pair_with(&net, settings(20, 2048), settings(1, 2048));
        b.e.set_pending_ttl(Duration::from_millis(200));
        let (p, _) = make_file(&a, "q.bin", 2 * MB as usize);
        let id = send(&a, &p).unwrap();
        wait_state(&b, &id, TransferState::Rejected);
        let s = b.e.sender();
        assert_eq!(s.transfer_accept(&id).unwrap_err(), "已过期");
        let n = states(&b, &id).len();
        assert_eq!(s.transfer_accept(&id).unwrap_err(), "已处理");
        assert_eq!(s.transfer_reject(&id).unwrap_err(), "已处理");
        assert_eq!(s.transfer_cancel(&id).unwrap_err(), "已处理");
        assert_eq!(states(&b, &id).len(), n);
        // 拒绝过的再拒绝也一样
        b.e.set_pending_ttl(Duration::from_secs(60));
        let id2 = send(&a, &p).unwrap();
        wait_until("待确认", || pendings(&b).iter().any(|x| x.0 == id2));
        s.transfer_reject(&id2).unwrap();
        let n = states(&b, &id2).len();
        assert_eq!(s.transfer_reject(&id2).unwrap_err(), "已处理");
        assert_eq!(s.transfer_accept(&id2).unwrap_err(), "已处理");
        assert_eq!(states(&b, &id2).len(), n);
    }

    /// 正在收的大文件之外，另一份已过时限的大文件再接受：报「已过期」，不报「请稍后再接受」。
    #[test]
    fn expired_beats_big_busy_on_accept() {
        let net = FakeNet::new();
        let (a, b) = pair_with(&net, settings(20, 2048), settings(1, 2048));
        b.e.pause_expiry_timer();
        b.e.set_pending_ttl(Duration::from_millis(500));
        slow_serve(&a, Duration::from_millis(200));
        let (p1, _) = make_file(&a, "e1.bin", 6 * MB as usize);
        let (p2, _) = make_file(&a, "e2.bin", 2 * MB as usize);
        let id1 = send(&a, &p1).unwrap();
        let id2 = send(&a, &p2).unwrap();
        wait_until("待确认", || pendings(&b).len() == 2);
        b.e.sender().transfer_accept(&id1).unwrap();
        wait_until("开始收", || !progress(&b, &id1).is_empty());
        std::thread::sleep(Duration::from_millis(600));
        assert!(lock(&b.e.inbox.big_file).is_some());
        assert_eq!(b.e.sender().transfer_accept(&id2).unwrap_err(), "已过期");
        let _ = b.e.sender().transfer_cancel(&id1);
    }

    /// 取消与收尾二选一：先收尾的之后取消回「已完成」，先取消的收尾不成。
    #[test]
    fn cancel_and_finish_are_exclusive() {
        let c = incoming::RecvCtl::new("pc-a", None);
        assert!(c.try_finish());
        c.set_cancel_flag();
        assert!(!c.cancelled());
        let c = incoming::RecvCtl::new("pc-a", None);
        c.set_cancel_flag();
        assert!(c.cancelled());
        assert!(!c.try_finish());
        // 对方取消也一样：收尾已开始的不算
        let c = incoming::RecvCtl::new("pc-a", None);
        assert!(c.try_finish());
        c.mark_peer_cancelled();
        assert!(!c.cancelled() && !c.aborted());
    }

    /// 收齐后、保存出结果前用户取消：等保存结果作答，保存失败回「已失败」、成功回「已完成」，与记录一致。
    fn cancel_while_saving(fail: bool) -> (Result<(), String>, TransferState) {
        let net = FakeNet::new();
        let (a, b) = pair_with(&net, settings(20, 2048), settings(20, 2048));
        let s = b.e.sender();
        let dir = b.recv.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        let tx = Mutex::new(tx);
        b.e.set_finish_hook(Arc::new(move |id| {
            let (s, id, tx) = (s.clone(), id.to_string(), lock(&tx).clone());
            std::thread::spawn(move || tx.send(s.transfer_cancel(&id)).unwrap());
            // 让取消先撞上收尾
            std::thread::sleep(Duration::from_millis(100));
            if fail {
                for f in files(&dir) {
                    std::fs::remove_file(dir.join(f)).unwrap();
                }
            }
        }));
        let (p, _) = make_file(&a, "save.bin", 4000);
        let id = send(&a, &p).unwrap();
        let got = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        let state = if fail {
            TransferState::Failed
        } else {
            TransferState::Done
        };
        wait_record(&b, &id, state);
        assert_eq!(last_state(&b, &id).unwrap().0, state);
        (got, state)
    }

    #[test]
    fn cancel_during_failed_save_reports_failed() {
        let (got, _) = cancel_while_saving(true);
        assert_eq!(got, Err("已失败".into()));
    }

    #[test]
    fn cancel_during_good_save_reports_done() {
        let (got, _) = cancel_while_saving(false);
        assert_eq!(got, Err("已完成".into()));
    }

    /// 发送方已发完记了完成，接收方在收齐前取消的通知晚到：改记取消，两边一致；别的设备冒充不理。
    #[test]
    fn late_cancel_after_sender_done_turns_cancelled() {
        let net = FakeNet::new();
        let (mut a, b) = pair_with(&net, settings(20, 2048), settings(20, 2048));
        let (p, _) = make_file(&a, "late.bin", 4000);
        let id = send(&a, &p).unwrap();
        wait_state(&a, &id, TransferState::Done);
        wait_state(&b, &id, TransferState::Done);
        let reject = |id: &str| Msg::Reject {
            id: id.into(),
            reason: "cancelled".into(),
        };
        a.e.on_inbound("pc-x", reject(&id));
        assert_eq!(last_state(&a, &id).unwrap().0, TransferState::Done);
        a.e.on_inbound("pc-b", reject(&id));
        assert_eq!(
            last_state(&a, &id),
            Some((TransferState::Cancelled, Some("对方已取消".into())))
        );
        wait_record(&a, &id, TransferState::Cancelled);
        // 只改一次
        let n = states(&a, &id).len();
        a.e.on_inbound("pc-b", reject(&id));
        assert_eq!(states(&a, &id).len(), n);
    }

    #[test]
    fn peer_cancel_after_last_chunk_is_not_lost() {
        let net = FakeNet::new();
        let (a, b) = pair_with(&net, settings(20, 2048), settings(20, 2048));
        let inbox_a = a.e.inbox.clone();
        // 发完最后一块、尚未收尾时对方的取消到达（发送循环已看不到取消标记）
        a.e.set_serve_hook(Arc::new(move |off, total| {
            if off == total {
                let id = lock(&inbox_a.out_sources).keys().next().cloned();
                if let Some(id) = id {
                    assert!(inbox_a.out_rejected("pc-b", &id, "cancelled"));
                }
            }
        }));
        let (p, _) = make_file(&a, "edge.bin", 4000);
        let id = send(&a, &p).unwrap();
        wait_record(&a, &id, TransferState::Cancelled);
        assert_eq!(
            last_state(&a, &id),
            Some((TransferState::Cancelled, Some("对方已取消".into())))
        );
        assert!(!states(&a, &id).iter().any(|s| s.0 == TransferState::Done));
        assert_eq!(sources(&a), 0);
        drop(b);
    }

    #[test]
    fn transfer_clear_keeps_pending() {
        let net = FakeNet::new();
        let (a, b) = pair_with(&net, settings(20, 2048), settings(1, 2048));
        let (small, _) = make_file(&a, "s.bin", 4000);
        let (big, _) = make_file(&a, "b.bin", 2 * MB as usize);
        let done = send(&a, &small).unwrap();
        wait_record(&b, &done, TransferState::Done);
        let pend = send(&a, &big).unwrap();
        wait_record(&b, &pend, TransferState::Pending);
        assert_eq!(b.e.sender().transfer_clear(), Ok(1));
        let ids: Vec<String> =
            b.e.sender()
                .transfer_list()
                .into_iter()
                .map(|r| r.id)
                .collect();
        assert_eq!(ids, std::slice::from_ref(&pend));
        let left: Vec<String> = TransferLog::open(b.log.clone())
            .list(now_ms())
            .into_iter()
            .map(|r| r.id)
            .collect();
        assert_eq!(left, [pend]);
    }

    /// 清除时还排在记录线程里的追加：先写完再清，不会在清除之后把已结束的项带回记录文件。
    #[test]
    fn transfer_clear_waits_for_queued_records() {
        let net = FakeNet::new();
        let (a, b) = pair_with(&net, settings(20, 2048), settings(20, 2048));
        let (p, _) = make_file(&a, "q.bin", 4000);
        let id = send(&a, &p).unwrap();
        let done = wait_record(&b, &id, TransferState::Done);
        // 攒住记录线程，再排一条已结束的追加
        let (go, hold) = mpsc::channel();
        let tx = lock(&b.e.inbox.transfer).records.clone().unwrap();
        tx.send(RecordJob::Hold(hold)).unwrap();
        b.e.inbox.record(&done);
        let s = b.e.sender();
        let clear = std::thread::spawn(move || s.transfer_clear());
        std::thread::sleep(Duration::from_millis(100));
        go.send(()).unwrap();
        assert_eq!(clear.join().unwrap(), Ok(1));
        assert_eq!(record(&b, &id), None);
        assert!(b.e.sender().transfer_list().is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn fifo_and_directories_are_not_sent() {
        let net = FakeNet::new();
        let (a, _b) = pair_with(&net, settings(20, 2048), settings(20, 2048));
        let fifo = a.root.path().join("管道");
        let c = std::ffi::CString::new(fifo.to_str().unwrap()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0);
        let t = Instant::now();
        assert_eq!(send(&a, &fifo), Err(SendError::Failed));
        assert_eq!(send(&a, a.root.path()), Err(SendError::Failed));
        // 打开的句柄不是普通文件也拒
        let key = key_of(&a.e, "pc-b");
        let dir = std::fs::File::open(a.root.path()).unwrap();
        assert_eq!(
            a.e.send_to(
                &key,
                SendWhat::File {
                    source: FileSource::Fd(dir),
                    name: "d".into(),
                },
            ),
            Err(SendError::Failed)
        );
        assert!(t.elapsed() < Duration::from_secs(2));
        assert_eq!(sources(&a), 0);
    }

    #[test]
    fn over_file_max_is_too_large() {
        let net = FakeNet::new();
        let (a, mut b) = pair_with(&net, settings(20, 1), settings(20, 1));
        let (p, _) = make_file(&a, "j.bin", (MB + 1) as usize);
        assert_eq!(send(&a, &p), Err(SendError::TooLarge { max_mb: 1 }));
        assert_eq!(sources(&a), 0);
        // 接收方也按自己的上限拒
        assert_eq!(
            inject(&mut b, "pc-a-1-0009", MB + 1),
            Some(Msg::Busy {
                id: "pc-a-1-0009".into()
            })
        );
        assert!(pendings(&b).is_empty());
    }

    #[test]
    fn empty_file_is_empty() {
        let net = FakeNet::new();
        let (a, _b) = pair_with(&net, settings(20, 2048), settings(20, 2048));
        let (p, _) = make_file(&a, "k.bin", 0);
        assert_eq!(send(&a, &p), Err(SendError::Empty));
        let missing = a.root.path().join("没有.bin");
        assert_eq!(send(&a, &missing), Err(SendError::Failed));
    }

    #[test]
    fn at_most_eight_pending_in_arrival_order() {
        let net = FakeNet::new();
        let (_a, mut b) = pair_with(&net, settings(20, 2048), settings(1, 2048));
        // 三台对端各至多 3 份：3 + 3 + 2 = 8
        let plan: Vec<(&str, String)> = [("pc-a", 3), ("pc-c", 3), ("pc-d", 2)]
            .into_iter()
            .flat_map(|(d, n)| (0..n).map(move |i| (d, format!("{d}-1-{i:04}"))))
            .collect();
        for (d, id) in &plan {
            assert_eq!(
                inject_from(&mut b, d, id, 2 * MB),
                Some(Msg::Ack { id: id.clone() })
            );
        }
        // 总数满：第 9 份回忙
        let id9 = "pc-e-1-0000".to_string();
        assert_eq!(
            inject_from(&mut b, "pc-e", &id9, 2 * MB),
            Some(Msg::Busy { id: id9 })
        );
        // 同 id 重复预告不重复列出
        assert_eq!(
            inject_from(&mut b, "pc-a", &plan[0].1, 2 * MB),
            Some(Msg::Ack {
                id: plan[0].1.clone()
            })
        );
        let got: Vec<String> = pendings(&b).into_iter().map(|p| p.0).collect();
        let want: Vec<String> = plan.iter().map(|p| p.1.clone()).collect();
        assert_eq!(got, want);
        // 处理掉一条后又有空位（pc-d 还没到 3 份）
        b.e.sender().transfer_reject(&plan[0].1).unwrap();
        let id = "pc-d-1-0100".to_string();
        assert_eq!(
            inject_from(&mut b, "pc-d", &id, 2 * MB),
            Some(Msg::Ack { id: id.clone() })
        );
    }

    #[test]
    fn at_most_three_pending_per_peer() {
        let net = FakeNet::new();
        let (_a, mut b) = pair_with(&net, settings(20, 2048), settings(1, 2048));
        for i in 0..3 {
            let id = format!("pc-a-1-{i:04}");
            assert_eq!(inject(&mut b, &id, 2 * MB), Some(Msg::Ack { id }));
        }
        let id = "pc-a-1-0003".to_string();
        assert_eq!(inject(&mut b, &id, 2 * MB), Some(Msg::Busy { id }));
        // 别的对端不受影响
        let id = "pc-c-1-0000".to_string();
        assert_eq!(
            inject_from(&mut b, "pc-c", &id, 2 * MB),
            Some(Msg::Ack { id })
        );
        assert_eq!(pendings(&b).len(), 4);
    }

    #[test]
    fn max_file_size_is_u64_and_one_more_is_rejected() {
        let net = FakeNet::new();
        let (_a, mut b) = pair_with(&net, settings(20, 2048), settings(20, 2048));
        let id = "pc-a-1-0001";
        assert_eq!(
            inject(&mut b, id, MAX_FILE),
            Some(Msg::Ack { id: id.into() })
        );
        assert_eq!(pendings(&b)[0].1, MAX_FILE);
        // 2 GiB + 1：协议层不合规，不回执、关连接
        assert_eq!(inject(&mut b, "pc-a-1-0002", MAX_FILE + 1), None);
        assert_eq!(pendings(&b).len(), 1);
    }

    #[test]
    fn sender_handles_two_gib_boundary_as_u64() {
        let net = FakeNet::new();
        let (a, b) = pair_with(&net, settings(20, 2048), settings(20, 2048));
        // 稀疏文件：不真占磁盘
        let p = a.root.path().join("huge.bin");
        let f = std::fs::File::create(&p).unwrap();
        f.set_len(MAX_FILE + 1).unwrap();
        assert_eq!(send(&a, &p), Err(SendError::TooLarge { max_mb: 2048 }));
        f.set_len(MAX_FILE).unwrap();
        let id = send(&a, &p).unwrap();
        wait_until("待确认", || pendings(&b).len() == 1);
        assert_eq!(pendings(&b)[0].1, MAX_FILE);
        a.e.sender().transfer_cancel(&id).unwrap();
        wait_state(&b, &id, TransferState::Cancelled);
    }

    #[test]
    fn images_and_text_skip_confirmation() {
        let net = FakeNet::new();
        let (a, b) = pair_with(&net, settings(20, 2048), settings(1, 2048));
        let key = key_of(&a.e, "pc-b");
        let mut jpg = b"\xff\xd8\xff\xe0".to_vec();
        jpg.extend(noise(3 * MB as usize, 7));
        assert_eq!(a.e.send_to(&key, SendWhat::Image(jpg.clone())), Ok(()));
        wait_until("图片收妥", || {
            sent(&b)
                .iter()
                .any(|m| matches!(m, FromSync::TransferDone { .. }))
        });
        assert!(pendings(&b).is_empty());
        // 第一步的路径不报第二步的状态与进度
        assert!(!sent(&b).iter().any(|m| matches!(
            m,
            FromSync::TransferState { .. } | FromSync::TransferProgress { .. }
        )));
    }

    #[test]
    fn transfer_list_newest_first() {
        let net = FakeNet::new();
        let (a, b) = pair_with(&net, settings(20, 2048), settings(1, 2048));
        let (p, _) = make_file(&a, "l.bin", 2 * MB as usize);
        let id1 = send(&a, &p).unwrap();
        wait_until("待确认", || pendings(&b).len() == 1);
        std::thread::sleep(Duration::from_millis(5));
        let id2 = send(&a, &p).unwrap();
        wait_until("待确认", || pendings(&b).len() == 2);
        let l = b.e.sender().transfer_list();
        let ids: Vec<&str> = l.iter().map(|r| r.id.as_str()).collect();
        assert_eq!(ids, [id2.as_str(), id1.as_str()]);
        assert!(l.iter().all(|r| r.state == TransferState::Pending));
    }

    #[test]
    fn unknown_ids_are_errors() {
        let net = FakeNet::new();
        let (_a, b) = pair_with(&net, settings(20, 2048), settings(20, 2048));
        let s = b.e.sender();
        assert!(s.transfer_accept("nope").is_err());
        assert!(s.transfer_reject("nope").is_err());
        assert!(s.transfer_cancel("nope").is_err());
    }

    #[test]
    fn reject_from_other_device_is_ignored() {
        let net = FakeNet::new();
        let (mut a, b) = pair_with(&net, settings(20, 2048), settings(1, 2048));
        let (p, _) = make_file(&a, "m.bin", 2 * MB as usize);
        let id = send(&a, &p).unwrap();
        wait_until("待确认", || pendings(&b).len() == 1);
        // 别的设备冒充拒绝：不撤源
        a.e.on_inbound(
            "pc-x",
            Msg::Reject {
                id: id.clone(),
                reason: "rejected".into(),
            },
        );
        assert_eq!(sources(&a), 1);
        assert!(
            states(&a, &id)
                .iter()
                .all(|s| s.0 != TransferState::Rejected)
        );
    }

    #[cfg(unix)]
    #[test]
    fn fd_source_is_sent_and_closed() {
        use std::os::fd::AsRawFd;
        let net = FakeNet::new();
        let (a, b) = pair_with(&net, settings(20, 2048), settings(20, 2048));
        let (p, body) = make_file(&a, "n.bin", (MB + 5) as usize);
        let f = std::fs::File::open(&p).unwrap();
        let raw = f.as_raw_fd();
        let key = key_of(&a.e, "pc-b");
        let id =
            a.e.sender()
                .send_to_id(
                    &key,
                    SendWhat::File {
                        source: FileSource::Fd(f),
                        name: "n.bin".into(),
                    },
                )
                .unwrap();
        wait_state(&b, &id, TransferState::Done);
        assert_eq!(std::fs::read(b.recv.join("n.bin")).unwrap(), body);
        wait_until("源撤销", || sources(&a) == 0);
        // 发送完毕由引擎关掉句柄
        assert!(
            std::fs::metadata(format!("/proc/self/fd/{raw}")).is_err() || {
                // 号可能已被别的文件复用：至少不再指向源文件
                std::fs::read_link(format!("/proc/self/fd/{raw}")).ok() != Some(p.clone())
            }
        );
    }
}
