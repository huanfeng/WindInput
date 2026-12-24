//! 设备互联三层开关的引擎闸门：`text`（同步剪贴板）与 `files`（文件互传）互不牵连，总开关之下各管各的。

use super::image_tests::{IMG, node, offers, png};
use super::send_to_tests::{key_of, texts, wait_peers, wait_until};
use super::*;
use wind_lan::FakeNet;

const PLAIN: CopyFlags = CopyFlags { excluded: false };

fn no_text() -> ClipSettings {
    ClipSettings { text: false, ..IMG }
}

fn no_files() -> ClipSettings {
    ClipSettings {
        files: false,
        ..IMG
    }
}

/// 文件互传不受 text 影响：「发送到」一段文字，对端回执即收下（被拒会回忙、这里返回 Err）。
fn send_to_works(a: &image_tests::Node) {
    let key = key_of(&a.e, "pc-b");
    assert_eq!(
        a.e.send_to(&key, SendWhat::Text("发送到照常".into())),
        Ok(())
    );
}

#[test]
fn text_on_copy_and_image_arrive() {
    let net = FakeNet::new();
    let dek = Dek::generate();
    let mut a = node(&net, "pc-a", &dek, IMG);
    let b = node(&net, "pc-b", &dek, IMG);
    wait_peers(&a.e, 1);
    a.e.on_local_copy("正常复制", PLAIN);
    a.e.on_local_image(&png(3), PLAIN);
    wait_until("b 收到文字与图片预告", || {
        texts(&b.core) == ["正常复制"] && offers(&b.core).len() == 1
    });
}

#[test]
fn text_off_receiver_drops_clip_and_image_offer_but_files_work() {
    let net = FakeNet::new();
    let dek = Dek::generate();
    let mut a = node(&net, "pc-a", &dek, IMG);
    let b = node(&net, "pc-b", &dek, no_text());
    wait_peers(&a.e, 1);
    a.e.on_local_copy("该被丢弃", PLAIN);
    a.e.on_local_image(&png(4), PLAIN);
    // 同一条发送线程按序处理：「发送到」回执时，前面的复制与图片预告都已推过
    send_to_works(&a);
    assert!(texts(&b.core).is_empty());
    assert!(offers(&b.core).is_empty());
}

#[test]
fn text_off_sender_sends_nothing_but_files_work() {
    let net = FakeNet::new();
    let dek = Dek::generate();
    let mut a = node(&net, "pc-a", &dek, no_text());
    let b = node(&net, "pc-b", &dek, IMG);
    wait_peers(&a.e, 1);
    a.e.on_local_copy("不该发出", PLAIN);
    a.e.on_local_image(&png(5), PLAIN);
    send_to_works(&a);
    assert!(texts(&b.core).is_empty());
    assert!(offers(&b.core).is_empty());
}

#[test]
fn text_off_at_runtime_stops_backlog_flush() {
    let net = FakeNet::new();
    let dek = Dek::generate();
    let mut a = node(&net, "pc-a", &dek, IMG);
    // 对端还没上线：这条复制留在待补发队列里
    a.e.on_local_copy("积压", PLAIN);
    a.e.set_settings(no_text());
    let b = node(&net, "pc-b", &dek, IMG);
    wait_peers(&a.e, 1);
    send_to_works(&a);
    assert!(texts(&b.core).is_empty());
}

#[test]
fn files_off_receiver_refuses_offers_but_clip_works() {
    let net = FakeNet::new();
    let dek = Dek::generate();
    let mut a = node(&net, "pc-a", &dek, IMG);
    let b = node(&net, "pc-b", &dek, no_files());
    wait_peers(&a.e, 1);
    a.e.on_local_copy("剪贴板照常", PLAIN);
    wait_until("b 收到剪贴板", || texts(&b.core) == ["剪贴板照常"]);
    let key = key_of(&a.e, "pc-b");
    // 对端公告里没有 files：发送前就拦下，不发过去再被拒
    assert_eq!(
        a.e.send_to(&key, SendWhat::Text("被拒".into())),
        Err(SendError::PeerNoFiles)
    );
    assert_eq!(
        a.e.send_to(&key, SendWhat::Image(png(6))),
        Err(SendError::PeerNoFiles)
    );
    assert!(b.w.images.lock().unwrap().is_empty());
}

#[test]
fn files_off_sender_blocks_send_to_but_clip_works() {
    let net = FakeNet::new();
    let dek = Dek::generate();
    let mut a = node(&net, "pc-a", &dek, no_files());
    let b = node(&net, "pc-b", &dek, IMG);
    wait_peers(&a.e, 1);
    let key = key_of(&a.e, "pc-b");
    assert_eq!(
        a.e.send_to(&key, SendWhat::Text("x".into())),
        Err(SendError::FilesOff)
    );
    assert_eq!(
        a.e.send_to(&key, SendWhat::Image(png(7))),
        Err(SendError::FilesOff)
    );
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("a.bin");
    std::fs::write(&p, b"abc").unwrap();
    assert_eq!(
        a.e.send_to(
            &key,
            SendWhat::File {
                source: FileSource::Path(p),
                name: "a.bin".into()
            }
        ),
        Err(SendError::FilesOff)
    );
    a.e.on_local_copy("剪贴板照常", PLAIN);
    wait_until("b 收到剪贴板", || texts(&b.core) == ["剪贴板照常"]);
}

#[test]
fn text_off_copy_is_not_queued_for_later() {
    let net = FakeNet::new();
    let dek = Dek::generate();
    let mut a = node(&net, "pc-a", &dek, no_text());
    let b = node(&net, "pc-b", &dek, IMG);
    wait_peers(&a.e, 1);
    a.e.on_local_copy("关着时复制的", PLAIN);
    a.e.set_settings(IMG);
    // 再开后的下一次复制会连带补发队列里欠的：关着时那条不能在里面
    a.e.on_local_copy("再开后复制的", PLAIN);
    wait_until("b 收到", || !texts(&b.core).is_empty());
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(texts(&b.core), ["再开后复制的"]);
}
