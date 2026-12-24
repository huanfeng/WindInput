//! 互传接收端：FileOffer 回执后后台取数，短文本写剪贴板、其余存进接收目录（docs/design/sync-transfer.md §4、§5）。
//! 清洗文件名、绝不覆盖、大小不符 / 中断 / 停引擎都删 `.qfpart`、写传输记录。

use super::image_tests::{IMG, offers, share_in};
use super::send_to_tests::{key_of, wait_peers, wait_until};
use super::*;
use crate::clip::image_cache::Audience;
use crate::testing::FakeCore;
use crate::transfer::record::{Direction, TransferLog, TransferState};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use wind_lan::{FakeDiscovery, FakeNet, FileKind, FileOffer};
use wind_sync_ipc::TransferKind;

/// 记下写进剪贴板的文字；`check` 在写入那一刻被调用（看防回弹是否已登记）。
#[derive(Default)]
struct TextRec {
    texts: Mutex<Vec<String>>,
    #[allow(clippy::type_complexity)]
    check: OnceLock<Box<dyn Fn(&str) + Send + Sync>>,
}

impl ClipWriter for TextRec {
    fn write_text(&self, t: &str) -> Result<(), String> {
        if let Some(f) = self.check.get() {
            f(t);
        }
        self.texts.lock().unwrap().push(t.into());
        Ok(())
    }
}

struct TNode {
    e: ClipEngine,
    core: Arc<FakeCore>,
    w: Arc<TextRec>,
    /// 接收目录的上一级（看有没有东西逃出接收目录）。
    root: tempfile::TempDir,
    recv: PathBuf,
    log: PathBuf,
    _img: tempfile::TempDir,
}

/// 接收目录为 `<root>/recv`（还不存在，引擎按需建），记录为 `<root>/log.jsonl`。
fn tnode(net: &FakeNet, dev: &str, dek: &Dek, s: ClipSettings) -> TNode {
    let core = Arc::new(FakeCore::default());
    let w = Arc::new(TextRec::default());
    let mut e = ClipEngine::with_writer(
        dev.into(),
        dek,
        s,
        Box::new(net.node()),
        core.clone(),
        w.clone(),
    );
    let img = tempfile::tempdir().unwrap();
    e.set_image_share(share_in(&img));
    let root = tempfile::tempdir().unwrap();
    let recv = root.path().join("recv");
    let log = root.path().join("log.jsonl");
    e.set_transfer(Some(recv.clone()), Some(log.clone()));
    TNode {
        e,
        core,
        w,
        root,
        recv,
        log,
        _img: img,
    }
}

fn pair(net: &FakeNet, dek: &Dek) -> (TNode, TNode) {
    let a = tnode(net, "pc-a", dek, IMG);
    let b = tnode(net, "pc-b", dek, IMG);
    wait_peers(&a.e, 1);
    wait_peers(&b.e, 1);
    (a, b)
}

/// 目录里的文件名（排序）；目录不存在为空。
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

fn dones(n: &TNode) -> Vec<FromSync> {
    n.core
        .sent
        .lock()
        .unwrap()
        .iter()
        .filter(|m| matches!(m, FromSync::TransferDone { .. }))
        .cloned()
        .collect()
}

fn failed(n: &TNode) -> Vec<String> {
    n.core
        .sent
        .lock()
        .unwrap()
        .iter()
        .filter_map(|m| match m {
            FromSync::TransferFailed { reason, .. } => Some(reason.clone()),
            _ => None,
        })
        .collect()
}

fn wait_done(n: &TNode, k: usize) {
    wait_until("收妥", || dones(n).len() >= k);
}

fn jpeg(seed: u8, len: usize) -> Vec<u8> {
    let mut b = b"\xff\xd8\xff\xe0".to_vec();
    b.extend((0..len as u32).map(|i| (i as u8).wrapping_mul(seed) ^ (i >> 8) as u8));
    b
}

/// 在 `a` 的缓存里放一份只给 `b_dev` 的正文，再把预告直接注入 `b`（绕开发送端的大小与名字规则）。
#[allow(clippy::too_many_arguments)]
fn inject_offer(
    a: &TNode,
    b: &mut TNode,
    id: &str,
    body: &[u8],
    kind: FileKind,
    mime: &str,
    name: &str,
    size: u64,
) -> Option<Msg> {
    {
        let share = a.e.inbox.share();
        let mut c = lock(&share.cache);
        let aud = Audience::Only {
            dev: "pc-b".into(),
            inst: String::new(),
            ip: None,
        };
        let c = c.as_mut().unwrap();
        if c.audience(id).is_none() {
            c.put_for(id, body, aud).unwrap();
        }
    }
    b.e.on_inbound(
        "pc-a",
        Msg::FileOffer(FileOffer {
            id: id.into(),
            from: "pc-a".into(),
            ts: 1,
            name: name.into(),
            size,
            mime: mime.into(),
            kind,
            thumb_png: Vec::new(),
        }),
    )
}

/// 等记录线程写完再读记录。
fn records(n: &TNode) -> Vec<crate::transfer::record::TransferRecord> {
    n.e.flush_records();
    TransferLog::open(n.log.clone()).list(now_ms())
}

fn acked(r: Option<Msg>, id: &str) {
    assert_eq!(r, Some(Msg::Ack { id: id.into() }));
}

fn busy(r: Option<Msg>, id: &str) {
    assert_eq!(r, Some(Msg::Busy { id: id.into() }));
}

fn files_off(r: Option<Msg>, id: &str) {
    assert_eq!(
        r,
        Some(Msg::Reject {
            id: id.into(),
            reason: wind_lan::REJECT_FILES_OFF.into()
        })
    );
}

#[test]
fn jpeg_lands_as_file_with_same_bytes() {
    let net = FakeNet::new();
    let dek = Dek::generate();
    let (a, b) = pair(&net, &dek);
    let body = jpeg(3, 3 * 1024 * 1024);
    let key = key_of(&a.e, "pc-b");
    assert_eq!(a.e.send_to(&key, SendWhat::Image(body.clone())), Ok(()));
    wait_done(&b, 1);
    let got = files(&b.recv);
    assert_eq!(got.len(), 1, "{got:?}");
    assert!(got[0].ends_with(".jpg"), "{got:?}");
    assert_eq!(std::fs::read(b.recv.join(&got[0])).unwrap(), body);
    let FromSync::TransferDone {
        to_clipboard,
        kind,
        path,
        size,
        name,
        from_name,
        ..
    } = dones(&b).remove(0)
    else {
        unreachable!()
    };
    assert!(!to_clipboard);
    assert_eq!(kind, TransferKind::Image);
    assert_eq!(size, body.len() as u64);
    assert_eq!(name, got[0]);
    assert_eq!(from_name, "pc-a");
    assert_eq!(PathBuf::from(path), b.recv.join(&got[0]));
    // 不当剪贴板图片预告列出，也不进图片缓存
    assert!(offers(&b.core).is_empty());
    assert_eq!(lock(&b.e.inbox.share().cache).as_ref().unwrap().len(), 0);
    assert!(b.w.texts.lock().unwrap().is_empty());
}

#[test]
fn same_name_twice_and_existing_file_are_not_overwritten() {
    let net = FakeNet::new();
    let dek = Dek::generate();
    let (a, mut b) = pair(&net, &dek);
    std::fs::create_dir_all(&b.recv).unwrap();
    std::fs::write(b.recv.join("a.jpg"), b"old").unwrap();
    let (x, y) = (jpeg(5, 1000), jpeg(7, 1200));
    let r = inject_offer(
        &a,
        &mut b,
        "pc-a-1-0001",
        &x,
        FileKind::Image,
        "image/jpeg",
        "a.jpg",
        1004,
    );
    acked(r, "pc-a-1-0001");
    let r = inject_offer(
        &a,
        &mut b,
        "pc-a-1-0002",
        &y,
        FileKind::Image,
        "image/jpeg",
        "a.jpg",
        1204,
    );
    acked(r, "pc-a-1-0002");
    wait_done(&b, 2);
    assert_eq!(files(&b.recv), ["a (2).jpg", "a (3).jpg", "a.jpg"]);
    assert_eq!(std::fs::read(b.recv.join("a.jpg")).unwrap(), b"old");
    assert_eq!(std::fs::read(b.recv.join("a (2).jpg")).unwrap(), x);
    assert_eq!(std::fs::read(b.recv.join("a (3).jpg")).unwrap(), y);
}

#[test]
fn duplicate_offer_id_lands_once() {
    let net = FakeNet::new();
    let dek = Dek::generate();
    let (a, mut b) = pair(&net, &dek);
    let x = jpeg(9, 500);
    for _ in 0..2 {
        let r = inject_offer(
            &a,
            &mut b,
            "pc-a-1-0003",
            &x,
            FileKind::Image,
            "image/jpeg",
            "d.jpg",
            504,
        );
        acked(r, "pc-a-1-0003");
    }
    wait_done(&b, 1);
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(files(&b.recv), ["d.jpg"]);
    assert_eq!(a.e.images_served(), 1);
    assert_eq!(dones(&b).len(), 1);
}

#[test]
fn text_of_16k_goes_to_clipboard_not_disk() {
    let net = FakeNet::new();
    let dek = Dek::generate();
    let (a, b) = pair(&net, &dek);
    let text = "字".repeat(MAX_TEXT / 3) + &"x".repeat(MAX_TEXT % 3);
    assert_eq!(text.len(), MAX_TEXT);
    // 写剪贴板那一刻防回弹已登记
    let bl = b.e.inbox.backlog();
    b.w.check
        .set(Box::new(move |t| {
            assert!(bl.remembers(filter::text_hash(t)), "写入前须先登记");
        }))
        .ok();
    let key = key_of(&a.e, "pc-b");
    assert_eq!(a.e.send_to(&key, SendWhat::Text(text.clone())), Ok(()));
    wait_done(&b, 1);
    assert_eq!(*b.w.texts.lock().unwrap(), std::slice::from_ref(&text));
    assert!(files(&b.recv).is_empty());
    let FromSync::TransferDone {
        to_clipboard,
        kind,
        path,
        ..
    } = dones(&b).remove(0)
    else {
        unreachable!()
    };
    assert!(to_clipboard);
    assert_eq!(kind, TransferKind::Text);
    assert!(path.is_empty());
    // 互传不进 cojt
    assert!(
        !b.core
            .sent
            .lock()
            .unwrap()
            .iter()
            .any(|m| matches!(m, FromSync::ClipReceived { .. }))
    );
}

#[test]
fn text_over_16k_is_saved_as_txt() {
    let net = FakeNet::new();
    let dek = Dek::generate();
    let (a, mut b) = pair(&net, &dek);
    let text = "y".repeat(MAX_TEXT + 1);
    let r = inject_offer(
        &a,
        &mut b,
        "pc-a-1-0004",
        text.as_bytes(),
        FileKind::Text,
        "text/plain",
        "长文本",
        text.len() as u64,
    );
    acked(r, "pc-a-1-0004");
    wait_done(&b, 1);
    assert_eq!(files(&b.recv), ["长文本.txt"]);
    assert_eq!(
        std::fs::read(b.recv.join("长文本.txt")).unwrap(),
        text.as_bytes()
    );
    assert!(b.w.texts.lock().unwrap().is_empty());
}

#[test]
fn empty_text_offer_is_rejected() {
    let net = FakeNet::new();
    let dek = Dek::generate();
    let (a, mut b) = pair(&net, &dek);
    let r = inject_offer(
        &a,
        &mut b,
        "pc-a-1-0005",
        b"",
        FileKind::Text,
        "text/plain",
        "t.txt",
        0,
    );
    assert_eq!(r, None);
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(a.e.images_served(), 0);
}

#[test]
fn hostile_names_stay_inside_receive_dir() {
    let net = FakeNet::new();
    let dek = Dek::generate();
    let (a, mut b) = pair(&net, &dek);
    let long = "长".repeat(300) + ".png";
    let names = [
        ("..\\..\\x", "x.jpg"),
        ("../../evil.jpg", "evil.jpg"),
        ("C:\\x.jpg", "x (2).jpg"),
        ("CON.txt", "_CON.jpg"),
        ("a.txt.", "a.jpg"),
        ("\u{202e}gpj.exe", "gpj.jpg"),
        ("...", "未命名.jpg"),
        (long.as_str(), ""),
    ];
    for (i, (raw, _)) in names.iter().enumerate() {
        let id = format!("pc-a-1-1{i:03}");
        let body = jpeg(i as u8 + 1, 100);
        let r = inject_offer(
            &a,
            &mut b,
            &id,
            &body,
            FileKind::Image,
            "image/jpeg",
            raw,
            104,
        );
        acked(r, &id);
        wait_done(&b, i + 1);
    }
    let got = files(&b.recv);
    assert_eq!(got.len(), names.len(), "{got:?}");
    for (_, want) in names.iter().filter(|(_, w)| !w.is_empty()) {
        assert!(got.iter().any(|g| g == want), "缺 {want}: {got:?}");
    }
    let long_got = got.iter().find(|g| g.starts_with('长')).unwrap();
    assert!(long_got.ends_with(".jpg") && long_got.chars().count() <= 120);
    // 上一级只有接收目录与记录，没有逃出来的
    assert_eq!(files(b.root.path()), ["log.jsonl", "recv"]);
    for d in dones(&b) {
        let FromSync::TransferDone { path, .. } = d else {
            unreachable!()
        };
        assert_eq!(Path::new(&path).parent(), Some(b.recv.as_path()));
    }
}

#[test]
fn declared_size_mismatch_leaves_nothing() {
    let net = FakeNet::new();
    let dek = Dek::generate();
    let (a, mut b) = pair(&net, &dek);
    let body = jpeg(11, 1000);
    // 声明多于实际、少于实际
    for (i, size) in [(0, 1004 + 10), (1, 1004 - 10)] {
        let id = format!("pc-a-1-200{i}");
        let r = inject_offer(
            &a,
            &mut b,
            &id,
            &body,
            FileKind::Image,
            "image/jpeg",
            "m.jpg",
            size,
        );
        acked(r, &id);
        wait_until("失败", || failed(&b).len() > i);
    }
    assert!(files(&b.recv).is_empty(), "{:?}", files(&b.recv));
    assert!(dones(&b).is_empty());
    let recs = records(&b);
    assert_eq!(recs.len(), 2);
    assert!(
        recs.iter()
            .all(|r| r.state == TransferState::Failed && r.path.is_empty())
    );
}

#[test]
fn unusable_receive_dir_fails_without_fetching() {
    let net = FakeNet::new();
    let dek = Dek::generate();
    let (a, mut b) = pair(&net, &dek);
    // 接收目录指向一个文件
    std::fs::write(&b.recv, b"not a dir").unwrap();
    let body = jpeg(13, 100);
    let r = inject_offer(
        &a,
        &mut b,
        "pc-a-1-3001",
        &body,
        FileKind::Image,
        "image/jpeg",
        "u.jpg",
        104,
    );
    // 回执前已知收不成：回忙，不回执
    assert_eq!(
        r,
        Some(Msg::Busy {
            id: "pc-a-1-3001".into()
        })
    );
    wait_until("失败", || !failed(&b).is_empty());
    assert_eq!(failed(&b), ["无法使用接收目录"]);
    // 发送方换连接重发同一条：仍拒，不误回执、不重复报失败
    let r = inject_offer(
        &a,
        &mut b,
        "pc-a-1-3001",
        &body,
        FileKind::Image,
        "image/jpeg",
        "u.jpg",
        104,
    );
    assert_eq!(
        r,
        Some(Msg::Busy {
            id: "pc-a-1-3001".into()
        })
    );
    assert_eq!(failed(&b).len(), 1);
    // 没给接收目录（移动端未接入时）也一样
    b.e.set_transfer(None, None);
    let r = inject_offer(
        &a,
        &mut b,
        "pc-a-1-3002",
        &body,
        FileKind::Image,
        "image/jpeg",
        "u.jpg",
        104,
    );
    assert_eq!(
        r,
        Some(Msg::Busy {
            id: "pc-a-1-3002".into()
        })
    );
    wait_until("失败", || failed(&b).len() == 2);
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(a.e.images_served(), 0);
}

#[test]
fn disabled_engine_refuses_with_files_off() {
    let net = FakeNet::new();
    let dek = Dek::generate();
    let (a, mut b) = pair(&net, &dek);
    b.e.set_settings(ClipSettings {
        enabled: false,
        ..IMG
    });
    let body = jpeg(15, 100);
    let r = inject_offer(
        &a,
        &mut b,
        "pc-a-1-4001",
        &body,
        FileKind::Image,
        "image/jpeg",
        "o.jpg",
        104,
    );
    files_off(r, "pc-a-1-4001");
    std::thread::sleep(Duration::from_millis(300));
    assert!(files(&b.recv).is_empty());
    assert_eq!(a.e.images_served(), 0);
    assert!(dones(&b).is_empty() && failed(&b).is_empty());
}

#[test]
fn image_over_limit_is_refused_with_notice() {
    let net = FakeNet::new();
    let dek = Dek::generate();
    let (a, mut b) = pair(&net, &dek);
    b.e.set_settings(ClipSettings {
        image_max_mb: 1,
        ..IMG
    });
    let r = inject_offer(
        &a,
        &mut b,
        "pc-a-1-5001",
        b"x",
        FileKind::Image,
        "image/jpeg",
        "big.jpg",
        (1 << 20) + 1,
    );
    busy(r, "pc-a-1-5001");
    std::thread::sleep(Duration::from_millis(200));
    assert!(b.core.sent.lock().unwrap().iter().any(|m| matches!(
        m,
        FromSync::ClipNotice {
            kind: ClipNotice::IncomingTooLarge { max_mb: 1 }
        }
    )));
    assert_eq!(a.e.images_served(), 0);
    assert!(files(&b.recv).is_empty());
}

#[test]
fn both_sides_keep_a_record() {
    let net = FakeNet::new();
    let dek = Dek::generate();
    let (a, b) = pair(&net, &dek);
    let body = jpeg(17, 2000);
    let key = key_of(&a.e, "pc-b");
    assert_eq!(a.e.send_to(&key, SendWhat::Image(body.clone())), Ok(()));
    wait_done(&b, 1);
    let out = records(&a);
    assert_eq!(out.len(), 1, "{out:?}");
    assert_eq!(out[0].dir, Direction::Out);
    assert_eq!(out[0].state, TransferState::Done);
    assert_eq!(out[0].peer, "pc-b");
    assert_eq!(out[0].size, body.len() as u64);
    let inn = records(&b);
    assert_eq!(inn.len(), 1, "{inn:?}");
    assert_eq!(inn[0].dir, Direction::In);
    assert_eq!(inn[0].id, out[0].id);
    assert_eq!(inn[0].peer, "pc-a");
    assert_eq!(PathBuf::from(&inn[0].path), b.recv.join(&inn[0].name));
    // 发送失败也记一条
    drop(b);
    wait_until("b 下线", || a.e.peer_list().is_empty());
    a.e.peers.apply(wind_lan::PeerEvent::Up(Peer::new(
        "pc-b",
        SocketAddr::from(([127, 0, 0, 1], 9)),
        ServiceKind::Clip {
            tag: group_tag(&dek.lan_psk()),
        },
        "gone",
    )));
    a.e.set_deliver_deadline(Duration::from_millis(500));
    assert_eq!(
        a.e.send_to("gone", SendWhat::Text("hi".into())),
        Err(SendError::Failed)
    );
    let out = records(&a);
    assert_eq!(out.len(), 2);
    assert_eq!(out[0].state, TransferState::Failed);
    assert_eq!(out[0].dir, Direction::Out);
}

/// 假发送方的行为：先发 `.0` 这几块，然后 `.1` 为真就关连接，否则一直挂着。
fn fake_sender(
    net: &FakeNet,
    dek: &Dek,
    dev: &str,
    chunks: Vec<(u64, u64, Vec<u8>)>,
    close: bool,
) -> FakeDiscovery {
    let port = serve_chunks([127, 0, 0, 1], dek, dev, chunks, close);
    let mut node = net.node();
    node.announce(&Announce::new(
        dev,
        port,
        ServiceKind::Clip {
            tag: group_tag(&dek.lan_psk()),
        },
    ))
    .unwrap();
    node
}

/// 在 `ip` 上起假发送方（不公告），回端口；行为同 [`fake_sender`]。
fn serve_chunks(
    ip: [u8; 4],
    dek: &Dek,
    dev: &str,
    chunks: Vec<(u64, u64, Vec<u8>)>,
    close: bool,
) -> u16 {
    let l = TcpListener::bind(SocketAddr::from((ip, 0))).unwrap();
    let port = l.local_addr().unwrap().port();
    let (psk, me) = (dek.lan_psk(), dev.to_string());
    std::thread::spawn(move || {
        for s in l.incoming().flatten() {
            let (psk, me, chunks) = (psk.clone(), me.clone(), chunks.clone());
            std::thread::spawn(move || {
                let Ok(mut ch) = SecureChannel::accept(s, &psk, &me) else {
                    return;
                };
                let Ok(Msg::ImageGet { id }) = ch.recv() else {
                    return;
                };
                for (offset, total, bytes) in chunks {
                    let _ = ch.send(&Msg::ImageChunk {
                        id: id.clone(),
                        offset,
                        total,
                        bytes,
                    });
                }
                if !close {
                    // 挂着不动，直到对端断开
                    let _ = ch.recv();
                }
            });
        }
    });
    port
}

fn file_offer(id: &str, from: &str, size: u64) -> Msg {
    Msg::FileOffer(FileOffer {
        id: id.into(),
        from: from.into(),
        ts: 1,
        name: "p.jpg".into(),
        size,
        mime: "image/jpeg".into(),
        kind: FileKind::Image,
        thumb_png: Vec::new(),
    })
}

#[test]
fn sender_dropping_midway_cleans_part() {
    let net = FakeNet::new();
    let dek = Dek::generate();
    let _s = fake_sender(&net, &dek, "pc-x", vec![(0, 1000, vec![7; 400])], true);
    let mut b = tnode(&net, "pc-b", &dek, IMG);
    wait_peers(&b.e, 1);
    acked(
        b.e.on_inbound("pc-x", file_offer("pc-x-1-0001", "pc-x", 1000)),
        "pc-x-1-0001",
    );
    wait_until("失败", || !failed(&b).is_empty());
    assert!(files(&b.recv).is_empty(), "{:?}", files(&b.recv));
    let recs = records(&b);
    assert_eq!(recs[0].state, TransferState::Failed);
}

#[test]
fn chunk_total_differs_from_declared_size() {
    let net = FakeNet::new();
    let dek = Dek::generate();
    // 第一块 total 与预告一致，第二块改口
    let chunks = vec![(0, 1000, vec![1; 500]), (500, 1200, vec![2; 500])];
    let _s = fake_sender(&net, &dek, "pc-x", chunks, true);
    let mut b = tnode(&net, "pc-b", &dek, IMG);
    wait_peers(&b.e, 1);
    acked(
        b.e.on_inbound("pc-x", file_offer("pc-x-1-0002", "pc-x", 1000)),
        "pc-x-1-0002",
    );
    wait_until("失败", || !failed(&b).is_empty());
    assert!(files(&b.recv).is_empty());
    assert!(dones(&b).is_empty());
}

#[test]
fn engine_stop_midway_cleans_part_and_reports() {
    let net = FakeNet::new();
    let dek = Dek::generate();
    let _s = fake_sender(&net, &dek, "pc-x", vec![(0, 1000, vec![7; 400])], false);
    let mut b = tnode(&net, "pc-b", &dek, IMG);
    wait_peers(&b.e, 1);
    acked(
        b.e.on_inbound("pc-x", file_offer("pc-x-1-0003", "pc-x", 1000)),
        "pc-x-1-0003",
    );
    wait_until(".qfpart 出现", || {
        files(&b.recv).iter().any(|f| f.ends_with(".qfpart"))
    });
    let TNode {
        e, core, recv, log, ..
    } = b;
    // 留着 root 免得目录先被删
    let root = b.root;
    drop(e);
    wait_until("停后报失败", || {
        core.sent
            .lock()
            .unwrap()
            .iter()
            .any(|m| matches!(m, FromSync::TransferFailed { .. }))
    });
    wait_until(".qfpart 删掉", || files(&recv).is_empty());
    wait_until("记录为失败", || {
        TransferLog::open(log.clone())
            .list(now_ms())
            .first()
            .is_some_and(|r| r.state == TransferState::Failed)
    });
    drop(root);
}

#[test]
fn place_never_overwrites() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    for link in [true, false] {
        std::fs::write(d.join("t.bin"), b"mine").unwrap();
        let part = d.join("t.bin.x.qfpart");
        std::fs::write(&part, b"new").unwrap();
        let e = put_no_replace(&part, &d.join("t.bin"), link).unwrap_err();
        assert_eq!(e.kind(), std::io::ErrorKind::AlreadyExists);
        assert_eq!(std::fs::read(d.join("t.bin")).unwrap(), b"mine");
        assert!(part.exists());
        put_no_replace(&part, &d.join("u.bin"), link).unwrap();
        assert_eq!(std::fs::read(d.join("u.bin")).unwrap(), b"new");
        assert!(!part.exists());
        std::fs::remove_file(d.join("u.bin")).unwrap();
    }
}

#[test]
fn part_file_picks_free_name_and_cleans_up_on_drop() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    std::fs::write(d.join("a.jpg"), b"x").unwrap();
    let mut p = PartFile::create(d, "a.jpg").unwrap();
    // 另一个同名接收拿到不同的 .qfpart
    let q = PartFile::create(d, "a.jpg").unwrap();
    assert_ne!(p.part, q.part);
    drop(q);
    p.write(b"hello").unwrap();
    let got = p.finish().unwrap();
    assert_eq!(got, d.join("a (2).jpg"));
    assert_eq!(std::fs::read(&got).unwrap(), b"hello");
    assert_eq!(files(d), ["a (2).jpg", "a.jpg"]);
    // 最终名在收的过程中被别人占了：另挑一个，不覆盖
    let mut r = PartFile::create(d, "b.jpg").unwrap();
    std::fs::write(d.join("b.jpg"), b"other").unwrap();
    r.write(b"mine").unwrap();
    let got = r.finish().unwrap();
    assert_ne!(got, d.join("b.jpg"));
    assert_eq!(std::fs::read(d.join("b.jpg")).unwrap(), b"other");
    assert_eq!(std::fs::read(&got).unwrap(), b"mine");
    assert!(files(d).iter().all(|f| !f.ends_with(".qfpart")));
}

/// 对方给的扩展名一律不用：图片按 mime 定扩展名，`.exe/.lnk/.url` 之类留不下来。
#[test]
fn image_extension_comes_from_mime_only() {
    let net = FakeNet::new();
    let dek = Dek::generate();
    let (a, mut b) = pair(&net, &dek);
    let cases = [
        ("evil.exe", "image/jpeg", "evil.jpg"),
        ("快捷方式.lnk", "image/png", "快捷方式.png"),
        ("站点.url", "image/webp", "站点.webp"),
        ("photo.jpg.exe", "image/gif", "photo.jpg.gif"),
    ];
    for (i, (raw, mime, want)) in cases.iter().enumerate() {
        let id = format!("pc-a-1-6{i:03}");
        let r = inject_offer(&a, &mut b, &id, b"xyz", FileKind::Image, mime, raw, 3);
        acked(r, &id);
        wait_done(&b, i + 1);
        assert!(
            files(&b.recv).iter().any(|f| f == want),
            "{want}: {:?}",
            files(&b.recv)
        );
    }
    // 不认得的 mime 不合规，拒收；任意文件只在开关 any-file 关着时拒收（开着见 engine_file_tests）
    let mut bad = vec![
        (FileKind::Image, "application/x-msdownload"),
        (FileKind::Image, "image/x-unknown"),
    ];
    if !wind_sync_ipc::ANY_FILE {
        bad.push((FileKind::File, "application/pdf"));
    }
    for (i, (kind, mime)) in bad.into_iter().enumerate() {
        let id = format!("pc-a-1-7{i:03}");
        assert_eq!(
            inject_offer(&a, &mut b, &id, b"xyz", kind, mime, "f.exe", 3),
            None
        );
    }
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(files(&b.recv).len(), cases.len());
}

/// 接收队列满：回忙，发送方立即得到失败、记 Out 失败；接收方报失败、不报收妥。
#[test]
fn full_queue_refuses_and_sender_fails_fast() {
    let net = FakeNet::new();
    let dek = Dek::generate();
    let _s = fake_sender(&net, &dek, "pc-x", vec![(0, 1000, vec![7; 400])], false);
    let a = tnode(&net, "pc-a", &dek, IMG);
    let mut b = tnode(&net, "pc-b", &dek, IMG);
    wait_peers(&a.e, 2);
    wait_peers(&b.e, 2);
    // 一份卡在途中，再排满队列
    for i in 0..=PREFETCH_QUEUE {
        let id = format!("pc-x-1-{i:04}");
        acked(b.e.on_inbound("pc-x", file_offer(&id, "pc-x", 1000)), &id);
        if i == 0 {
            wait_until(".qfpart 出现", || {
                files(&b.recv).iter().any(|f| f.ends_with(".qfpart"))
            });
        }
    }
    let key = key_of(&a.e, "pc-b");
    let t = Instant::now();
    assert_eq!(
        a.e.send_to(&key, SendWhat::Text("满了".into())),
        Err(SendError::Failed)
    );
    assert!(t.elapsed() < Duration::from_secs(3), "{:?}", t.elapsed());
    let out = records(&a);
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].state, TransferState::Failed);
    wait_until("接收方报失败", || {
        failed(&b).iter().any(|r| r.contains("队列已满"))
    });
    assert!(dones(&b).is_empty());
    assert!(b.w.texts.lock().unwrap().is_empty());
}

/// 撞号：两台同号对端，只有预告来源地址上的那台有这份；按来源地址挑，不按设备号随便挑。
#[test]
#[cfg_attr(target_vendor = "apple", ignore = "macOS 回环默认只有 127.0.0.1")]
fn twin_devices_fetch_from_offer_address() {
    let net = FakeNet::new();
    let dek = Dek::generate();
    let body = vec![5u8; 600];
    let wrong = serve_chunks([127, 0, 0, 1], &dek, "pc-x", Vec::new(), true);
    let right = serve_chunks(
        [127, 0, 0, 2],
        &dek,
        "pc-x",
        vec![(0, 600, body.clone())],
        true,
    );
    let b = tnode(&net, "pc-b", &dek, IMG);
    super::send_to_tests::inject(&b.e, &dek, "pc-x", [127, 0, 0, 1], wrong, "x1");
    super::send_to_tests::inject(&b.e, &dek, "pc-x", [127, 0, 0, 2], right, "x2");
    let r = b.e.inbox.handle(
        "pc-x",
        Some(IpAddr::from([127, 0, 0, 2])),
        file_offer("pc-x-1-0009", "pc-x", 600),
    );
    assert!(matches!(r, Verdict::Reply(Msg::Ack { .. })));
    wait_until("收妥或失败", || {
        !dones(&b).is_empty() || !failed(&b).is_empty()
    });
    assert!(failed(&b).is_empty(), "{:?}", failed(&b));
    assert_eq!(std::fs::read(b.recv.join("p.jpg")).unwrap(), body);
}

#[test]
fn send_to_cache_failure_records_out_failed() {
    let net = FakeNet::new();
    let dek = Dek::generate();
    let (a, _b) = pair(&net, &dek);
    // 缓存单张上限压到很小：缓存失败
    if let Some(c) = lock(&a.e.inbox.share().cache).as_mut() {
        c.set_single_limit(1);
    }
    let key = key_of(&a.e, "pc-b");
    assert_eq!(
        a.e.send_to(&key, SendWhat::Text("放不进缓存".into())),
        Err(SendError::Failed)
    );
    let out = records(&a);
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].state, TransferState::Failed);
    assert_eq!(out[0].dir, Direction::Out);
}

/// 超限只提示一次：同 id 重发不再提示（先去重再看上限）。
#[test]
fn over_limit_notice_once_per_id() {
    let net = FakeNet::new();
    let dek = Dek::generate();
    let (a, mut b) = pair(&net, &dek);
    b.e.set_settings(ClipSettings {
        image_max_mb: 1,
        ..IMG
    });
    for _ in 0..2 {
        let r = inject_offer(
            &a,
            &mut b,
            "pc-a-1-8001",
            b"x",
            FileKind::Image,
            "image/jpeg",
            "big.jpg",
            (1 << 20) + 1,
        );
        busy(r, "pc-a-1-8001");
    }
    let n = b
        .core
        .sent
        .lock()
        .unwrap()
        .iter()
        .filter(|m| matches!(m, FromSync::ClipNotice { .. }))
        .count();
    assert_eq!(n, 1);
}

/// 接收线程不在（引擎没起）：报「无法接收」，不说队列满。
#[test]
fn no_receiver_thread_reports_cannot_receive() {
    let net = FakeNet::new();
    let dek = Dek::generate();
    let (_a, mut b) = pair(&net, &dek);
    lock(&b.e.inbox.prefetch).take();
    let r =
        b.e.on_inbound("pc-a", file_offer("pc-a-1-9001", "pc-a", 100));
    assert_eq!(
        r,
        Some(Msg::Busy {
            id: "pc-a-1-9001".into()
        })
    );
    assert_eq!(failed(&b), ["无法接收（接收线程未运行）"]);
}

/// 引擎接上记录文件时压缩一次：损坏行去掉，只留有效条目。
#[test]
fn set_transfer_compacts_log() {
    let net = FakeNet::new();
    let dek = Dek::generate();
    let mut n = tnode(&net, "pc-a", &dek, IMG);
    let rec = |id: &str| {
        serde_json::json!({
            "id": id, "dir": "in", "peer": "p", "name": "a.jpg", "size": 1,
            "ts": now_ms(), "state": "done", "path": ""
        })
        .to_string()
    };
    // tnode 里已接过一次：等那次的压缩做完再写，否则它可能读到写了一半的空文件并改名盖回来
    n.e.flush_records();
    std::fs::write(&n.log, format!("{}\n垃圾\n{}\n", rec("x1"), rec("x2"))).unwrap();
    n.e.set_transfer(Some(n.recv.clone()), Some(n.log.clone()));
    n.e.flush_records();
    let text = std::fs::read_to_string(&n.log).unwrap();
    assert_eq!(text.lines().count(), 2, "{text}");
    assert!(!text.contains("垃圾"));
}

/// 设置里配了接收目录就落那里，而不是宿主给的默认目录。
#[test]
fn configured_recv_dir_overrides_default() {
    let net = FakeNet::new();
    let dek = Dek::generate();
    let a = tnode(&net, "pc-a", &dek, IMG);
    let mut b = tnode(&net, "pc-b", &dek, IMG);
    wait_peers(&a.e, 1);
    wait_peers(&b.e, 1);
    let custom = b.root.path().join("自选");
    let mut s = IMG;
    s.recv_dir = custom.to_string_lossy().into_owned();
    b.e.set_settings(s);
    let mut jpg = b"\xff\xd8\xff\xe0".to_vec();
    jpg.extend([7u8; 64]);
    assert_eq!(
        a.e.send_to(&key_of(&a.e, "pc-b"), SendWhat::Image(jpg)),
        Ok(())
    );
    wait_until("b 收妥", || !dones(&b).is_empty());
    assert_eq!(files(&custom).len(), 1);
    assert!(files(&b.recv).is_empty());
}

/// 对方回执后算在途，取完归零；同 id 取完后再减无事发生。
#[test]
fn pending_outgoing_counts_until_fetched() {
    use super::send_to_tests::{capture_peer, fetch_as};
    let net = FakeNet::new();
    let dek = Dek::generate();
    let a = tnode(&net, "pc-a", &dek, IMG);
    let b = capture_peer(Some(&net), &dek, "pc-b", [127, 0, 0, 1]);
    wait_peers(&a.e, 1);
    let sender = a.e.sender();
    assert_eq!(sender.pending_outgoing(), 0);
    let key = key_of(&a.e, "pc-b");
    assert_eq!(a.e.send_to(&key, SendWhat::Text("取我".into())), Ok(()));
    assert_eq!(a.e.pending_outgoing(), 1);
    assert_eq!(sender.pending_outgoing(), 1);
    let id = b.offers()[0].id.clone();
    assert_eq!(
        fetch_as(&a.e, &dek, "pc-b", &id).unwrap(),
        "取我".as_bytes()
    );
    wait_until("取完归零", || a.e.pending_outgoing() == 0);
    a.e.inbox.outgoing_done(&id);
    assert_eq!(a.e.pending_outgoing(), 0);
}

/// 对方接收端真实落盘：收妥后发送方归零。
#[test]
fn pending_outgoing_zero_after_real_receive() {
    let net = FakeNet::new();
    let dek = Dek::generate();
    let (a, b) = pair(&net, &dek);
    let key = key_of(&a.e, "pc-b");
    assert_eq!(a.e.send_to(&key, SendWhat::Image(jpeg(21, 5000))), Ok(()));
    wait_done(&b, 1);
    wait_until("归零", || a.e.pending_outgoing() == 0);
}

/// 对方一直不来取：到时限自动归零；引擎停掉清零。
#[test]
fn pending_outgoing_expires_and_clears_on_stop() {
    use super::send_to_tests::capture_peer;
    let net = FakeNet::new();
    let dek = Dek::generate();
    let a = tnode(&net, "pc-a", &dek, IMG);
    let _b = capture_peer(Some(&net), &dek, "pc-b", [127, 0, 0, 1]);
    wait_peers(&a.e, 1);
    let key = key_of(&a.e, "pc-b");
    a.e.set_outgoing_ttl(Duration::from_millis(300));
    assert_eq!(a.e.send_to(&key, SendWhat::Text("没人取".into())), Ok(()));
    assert_eq!(a.e.pending_outgoing(), 1);
    wait_until("到期归零", || a.e.pending_outgoing() == 0);
    a.e.set_outgoing_ttl(Duration::from_secs(60));
    assert_eq!(a.e.send_to(&key, SendWhat::Text("又一条".into())), Ok(()));
    let sender = a.e.sender();
    assert_eq!(sender.pending_outgoing(), 1);
    drop(a.e);
    assert_eq!(sender.pending_outgoing(), 0);
}

/// 对方拒收（总开关关着，回 files_off）或发不出去（回忙）：不计在途，发送方即刻失败。
#[test]
fn refused_or_failed_send_is_not_pending() {
    let net = FakeNet::new();
    let dek = Dek::generate();
    let (mut a, mut b) = pair(&net, &dek);
    b.e.set_settings(ClipSettings {
        enabled: false,
        ..IMG
    });
    let key = key_of(&a.e, "pc-b");
    let t = Instant::now();
    assert_eq!(
        a.e.send_to(&key, SendWhat::Text("关着".into())),
        Err(SendError::PeerNoFiles)
    );
    assert!(t.elapsed() < Duration::from_secs(3));
    assert_eq!(a.e.pending_outgoing(), 0);
    // 超限也回忙；先等 a 从公告里得知 b 又开了文件互传
    b.e.set_settings(ClipSettings {
        image_max_mb: 1,
        ..IMG
    });
    wait_until("a 看到 b 恢复文件互传", || {
        a.e.peer_list().iter().all(|p| p.files)
    });
    a.e.set_settings(ClipSettings {
        image_max_mb: 5,
        ..IMG
    });
    assert_eq!(
        a.e.send_to(&key, SendWhat::Image(jpeg(23, 2 << 20))),
        Err(SendError::Failed)
    );
    assert_eq!(a.e.pending_outgoing(), 0);
    let out = records(&a);
    assert!(out.iter().all(|r| r.state == TransferState::Failed));
    drop(b);
}

fn set_mtime(p: &Path, ago: Duration) {
    let f = std::fs::File::options().write(true).open(p).unwrap();
    f.set_modified(std::time::SystemTime::now() - ago).unwrap();
}

/// 残留清理：只删接收目录顶层、超过 24 小时的本功能临时文件；别家的 `.part`、新的、子目录与链接都不碰。
#[test]
fn stale_qfparts_are_cleaned_only() {
    let d = tempfile::tempdir().unwrap();
    let dir = d.path();
    let day = Duration::from_secs(25 * 3600);
    for f in ["old.jpg.qfpart", "new.jpg.qfpart", "x.part", "y.jpg"] {
        std::fs::write(dir.join(f), b"x").unwrap();
    }
    set_mtime(&dir.join("old.jpg.qfpart"), day);
    set_mtime(&dir.join("x.part"), day);
    set_mtime(&dir.join("y.jpg"), day);
    std::fs::create_dir(dir.join("sub")).unwrap();
    std::fs::write(dir.join("sub/deep.qfpart"), b"x").unwrap();
    set_mtime(&dir.join("sub/deep.qfpart"), day);
    std::fs::create_dir(dir.join("d.qfpart")).unwrap();
    #[cfg(unix)]
    {
        let outside = tempfile::tempdir().unwrap();
        let target = outside.path().join("t.qfpart");
        std::fs::write(&target, b"x").unwrap();
        set_mtime(&target, day);
        std::os::unix::fs::symlink(&target, dir.join("link.qfpart")).unwrap();
        clean_stale_parts(dir, std::time::SystemTime::now(), STALE_PART_AGE);
        assert!(target.exists(), "不跟随链接");
        assert!(dir.join("link.qfpart").symlink_metadata().is_ok());
    }
    clean_stale_parts(dir, std::time::SystemTime::now(), STALE_PART_AGE);
    assert!(!dir.join("old.jpg.qfpart").exists());
    for keep in [
        "new.jpg.qfpart",
        "x.part",
        "y.jpg",
        "sub/deep.qfpart",
        "d.qfpart",
    ] {
        assert!(dir.join(keep).exists(), "{keep}");
    }
}

/// 建引擎接上接收目录时清残留。
#[test]
fn set_transfer_cleans_stale_qfparts() {
    let net = FakeNet::new();
    let dek = Dek::generate();
    let mut n = tnode(&net, "pc-a", &dek, IMG);
    std::fs::create_dir_all(&n.recv).unwrap();
    std::fs::write(n.recv.join("old.qfpart"), b"x").unwrap();
    set_mtime(&n.recv.join("old.qfpart"), Duration::from_secs(25 * 3600));
    std::fs::write(n.recv.join("x.part"), b"x").unwrap();
    set_mtime(&n.recv.join("x.part"), Duration::from_secs(25 * 3600));
    n.e.set_transfer(Some(n.recv.clone()), Some(n.log.clone()));
    n.e.flush_records();
    assert_eq!(files(&n.recv), ["x.part"]);
}

/// 接收目录检查卡住（慢速网络盘）：至多约 2 秒按不可用回忙，连接线程不被拖住。
#[test]
fn slow_dir_check_times_out_to_busy() {
    let net = FakeNet::new();
    let dek = Dek::generate();
    let (a, mut b) = pair(&net, &dek);
    *lock(&b.e.inbox.dir_check) = Arc::new(|_: &Path| {
        std::thread::sleep(Duration::from_secs(5));
        true
    });
    let t = Instant::now();
    let r = inject_offer(
        &a,
        &mut b,
        "pc-a-1-a001",
        &jpeg(3, 10),
        FileKind::Image,
        "image/jpeg",
        "s.jpg",
        14,
    );
    busy(r, "pc-a-1-a001");
    let took = t.elapsed();
    assert!(
        took >= Duration::from_millis(1900) && took < Duration::from_millis(2500),
        "{took:?}"
    );
    assert_eq!(failed(&b), ["无法使用接收目录"]);
    // 上一次检查还卡着：这一份各查各的，同样按超时回忙（同时挂着的检查数另有上限）
    let t = Instant::now();
    let r = inject_offer(
        &a,
        &mut b,
        "pc-a-1-a002",
        &jpeg(3, 10),
        FileKind::Image,
        "image/jpeg",
        "s.jpg",
        14,
    );
    busy(r, "pc-a-1-a002");
    let took = t.elapsed();
    assert!(
        took >= Duration::from_millis(1900) && took < Duration::from_millis(2500),
        "{took:?}"
    );
}

/// 发送方回忙（发送名额满）不算取完：接收方退避重取成功后才归零。
#[test]
fn busy_server_keeps_pending_until_refetched() {
    use crate::clip::image_share::SendSlot;
    let net = FakeNet::new();
    let dek = Dek::generate();
    let (a, b) = pair(&net, &dek);
    b.e.set_prefetch_retry(Duration::from_millis(300));
    let share = a.e.inbox.share();
    let slots: Vec<_> = (0..crate::clip::image_share::MAX_IMAGE_SENDS)
        .map(|_| SendSlot::take(&share).unwrap())
        .collect();
    let key = key_of(&a.e, "pc-b");
    assert_eq!(a.e.send_to(&key, SendWhat::Image(jpeg(31, 3000))), Ok(()));
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(a.e.images_served(), 0);
    assert_eq!(a.e.pending_outgoing(), 1);
    assert!(dones(&b).is_empty());
    drop(slots);
    wait_done(&b, 1);
    wait_until("归零", || a.e.pending_outgoing() == 0);
}

/// 服务端发到一半中断（对方不读、发送超时）：也减一。
#[test]
fn interrupted_send_image_clears_pending() {
    use super::send_to_tests::capture_peer;
    let net = FakeNet::new();
    let dek = Dek::generate();
    let a = tnode(&net, "pc-a", &dek, IMG);
    let b = capture_peer(Some(&net), &dek, "pc-b", [127, 0, 0, 1]);
    wait_peers(&a.e, 1);
    a.e.image_fetcher()
        .set_send_deadline(Duration::from_millis(300));
    let key = key_of(&a.e, "pc-b");
    assert_eq!(
        a.e.send_to(&key, SendWhat::Image(jpeg(33, 16 << 20))),
        Ok(())
    );
    assert_eq!(a.e.pending_outgoing(), 1);
    let id = b.offers()[0].id.clone();
    // 取数但一块也不读
    let s = TcpStream::connect(("127.0.0.1", a.e.port().unwrap())).unwrap();
    let mut ch = SecureChannel::connect(s, &dek.lan_psk(), "pc-b").unwrap();
    ch.send(&Msg::ImageGet { id }).unwrap();
    wait_until("中断后归零", || a.e.pending_outgoing() == 0);
    drop(ch);
}

/// 磁盘写满：无最终文件、无临时文件，报失败、记失败。
#[test]
fn disk_full_leaves_nothing() {
    let net = FakeNet::new();
    let dek = Dek::generate();
    let (a, b) = pair(&net, &dek);
    *lock(&b.e.inbox.disk_quota) = Some(1000);
    let key = key_of(&a.e, "pc-b");
    assert_eq!(a.e.send_to(&key, SendWhat::Image(jpeg(35, 3000))), Ok(()));
    wait_until("失败", || !failed(&b).is_empty());
    assert!(files(&b.recv).is_empty(), "{:?}", files(&b.recv));
    assert!(dones(&b).is_empty());
    let recs = records(&b);
    assert_eq!(recs[0].state, TransferState::Failed);
    assert!(recs[0].path.is_empty());
}

/// 短文本不是 UTF-8：不写剪贴板，报失败、记失败。
#[test]
fn non_utf8_short_text_fails() {
    let net = FakeNet::new();
    let dek = Dek::generate();
    let (a, mut b) = pair(&net, &dek);
    let r = inject_offer(
        &a,
        &mut b,
        "pc-a-1-b001",
        &[0xff, 0xfe, 0x41],
        FileKind::Text,
        "text/plain",
        "t.txt",
        3,
    );
    acked(r, "pc-a-1-b001");
    wait_until("失败", || !failed(&b).is_empty());
    assert!(failed(&b)[0].contains("UTF-8"), "{:?}", failed(&b));
    assert!(b.w.texts.lock().unwrap().is_empty());
    assert!(dones(&b).is_empty());
    assert_eq!(records(&b)[0].state, TransferState::Failed);
}
