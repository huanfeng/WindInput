use super::*;
use crate::{ClipItem, Msg};
use std::net::{TcpListener, TcpStream};
use std::thread;
use wind_sync::Dek;

type Pair = (
    Result<SecureChannel, LanError>,
    Result<SecureChannel, LanError>,
);

/// 本机回环建一对通道：返回 (accept 端, connect 端)。
fn pair(server_psk: &LanPsk, client_psk: &LanPsk, server_dev: &str, client_dev: &str) -> Pair {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let psk = server_psk.clone();
    let dev = server_dev.to_string();
    let server = thread::spawn(move || {
        let (s, _) = listener.accept().unwrap();
        SecureChannel::accept(s, &psk, &dev)
    });
    let client = SecureChannel::connect(TcpStream::connect(addr).unwrap(), client_psk, client_dev);
    (server.join().unwrap(), client)
}

fn clip(text: &str) -> Msg {
    Msg::Clip(ClipItem {
        id: format!("d-{text}"),
        from: "d".into(),
        ts: 1,
        text: text.into(),
    })
}

#[test]
fn roundtrip_clip_over_loopback() {
    let psk = Dek::generate().lan_psk();
    let (server, client) = pair(&psk, &psk, "srv", "cli");
    let (mut server, mut client) = (server.unwrap(), client.unwrap());

    client.send(&clip("账号")).unwrap();
    client.send(&clip("密码")).unwrap();
    assert_eq!(server.recv().unwrap(), clip("账号"));
    assert_eq!(server.recv().unwrap(), clip("密码"));

    server.send(&clip("回")).unwrap();
    assert_eq!(client.recv().unwrap(), clip("回"));
}

#[test]
fn large_message_is_chunked() {
    // 远超单条 Noise 消息上限 65535 字节，必须分片且按序重组。
    let psk = Dek::generate().lan_psk();
    let (server, client) = pair(&psk, &psk, "a", "b");
    let (mut server, mut client) = (server.unwrap(), client.unwrap());
    let m = Msg::ImageChunk {
        id: "img".into(),
        offset: 0,
        total: 1_000_003,
        bytes: (0..=255u8).cycle().take(1_000_003).collect(),
    };
    let r = thread::spawn(move || server.recv().unwrap());
    client.send(&m).unwrap();
    client.send(&Msg::Ping).unwrap();
    assert_eq!(r.join().unwrap(), m);
}

#[test]
fn peer_dev_is_exposed() {
    let psk = Dek::generate().lan_psk();
    let (server, client) = pair(&psk, &psk, "dev-srv", "dev-cli");
    assert_eq!(server.unwrap().peer_dev(), "dev-cli");
    assert_eq!(client.unwrap().peer_dev(), "dev-srv");
}

#[test]
fn wrong_psk_fails_auth() {
    let (server, client) = pair(
        &Dek::generate().lan_psk(),
        &Dek::generate().lan_psk(),
        "srv",
        "cli",
    );
    // 服务端在第一条握手消息上解密失败：拿不到对端设备号，也就不会有任何明文。
    assert!(matches!(server, Err(LanError::Auth)), "{server:?}");
    // 发起端收不到合法的第二条握手消息，同样建不起通道。
    assert!(client.is_err());
}

#[test]
fn wrong_psk_initiator_payload_stays_hidden() {
    // 不同 PSK 的发起端发来的第一条握手消息里，设备号必须是密文（psk0 已加密载荷）。
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let psk = Dek::generate().lan_psk();
    let t = thread::spawn(move || {
        let _ = SecureChannel::connect(TcpStream::connect(addr).unwrap(), &psk, "SECRET-DEV-ID");
    });
    let (mut s, _) = listener.accept().unwrap();
    let raw = read_noise(&mut s).unwrap();
    drop(s);
    t.join().unwrap();
    let needle = b"SECRET-DEV-ID";
    assert!(!raw.windows(needle.len()).any(|w| w == needle));
}

#[test]
fn oversize_declared_frame_rejected_over_channel() {
    let psk = Dek::generate().lan_psk();
    let (server, client) = pair(&psk, &psk, "a", "b");
    let (mut server, mut client) = (server.unwrap(), client.unwrap());
    client
        .write_plain(&(13u32 * 1024 * 1024).to_be_bytes())
        .unwrap();
    assert!(matches!(server.recv(), Err(LanError::TooLarge)));
}

#[test]
fn tampered_ciphertext_fails_auth() {
    let psk = Dek::generate().lan_psk();
    let (server, client) = pair(&psk, &psk, "a", "b");
    let (mut server, mut client) = (server.unwrap(), client.unwrap());
    // 手工加密一帧再翻转一位写出。
    let frame = crate::frame::encode(&clip("x")).unwrap();
    let mut buf = vec![0u8; MAX_NOISE];
    let n = client.noise.write_message(&frame, &mut buf).unwrap();
    buf[n - 1] ^= 1;
    write_noise(&mut client.stream, &buf[..n]).unwrap();
    assert!(matches!(server.recv(), Err(LanError::Auth)));
}

#[test]
fn peer_close_is_io_error() {
    let psk = Dek::generate().lan_psk();
    let (server, client) = pair(&psk, &psk, "a", "b");
    let mut server = server.unwrap();
    drop(client.unwrap());
    assert!(matches!(server.recv(), Err(LanError::Io(_))));
}

#[test]
fn empty_chunk_rejected() {
    // 已认证的对端发空片：拒收，否则可无限喂空片拖住接收方。
    let psk = Dek::generate().lan_psk();
    let (server, client) = pair(&psk, &psk, "a", "b");
    let (mut server, mut client) = (server.unwrap(), client.unwrap());
    let frame = crate::frame::encode(&Msg::Ping).unwrap();
    client.write_plain(&frame[..4]).unwrap();
    let mut buf = vec![0u8; MAX_NOISE];
    let n = client.noise.write_message(&[], &mut buf).unwrap();
    write_noise(&mut client.stream, &buf[..n]).unwrap();
    client.write_plain(&frame[4..]).unwrap();
    assert!(matches!(server.recv(), Err(LanError::Frame)));
}

/// 设了总时限后，对端慢吐字节（每次都赶在单次读超时之前）也拖不过总时限：收在总时限附近失败。
#[test]
fn deadline_bounds_slow_trickle() {
    use std::io::Write;
    use std::time::{Duration, Instant};
    let psk = Dek::generate().lan_psk();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let p2 = psk.clone();
    let server = thread::spawn(move || {
        let (s, _) = listener.accept().unwrap();
        let mut raw = s.try_clone().unwrap();
        let _ch = SecureChannel::accept(s, &p2, "srv").unwrap();
        // 声明一条很长的 Noise 消息，然后每 100 ms 给 1 字节
        let _ = raw.write_all(&[0xFF, 0xFF]);
        for _ in 0..100 {
            if raw.write_all(&[0]).is_err() {
                break;
            }
            thread::sleep(Duration::from_millis(100));
        }
    });
    let s = TcpStream::connect(addr).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let mut ch = SecureChannel::connect(s, &psk, "cli").unwrap();
    let t = Instant::now();
    ch.set_deadline(
        Instant::now() + Duration::from_millis(600),
        Duration::from_secs(5),
    );
    assert!(ch.recv().is_err());
    let took = t.elapsed();
    assert!(took < Duration::from_millis(1500), "被慢吐拖了 {took:?}");
    drop(ch);
    server.join().unwrap();
}

/// 带总时限的握手：对端握手阶段慢吐字节也拖不过总时限。
#[test]
fn handshake_within_deadline_bounds_trickle() {
    use std::io::Write;
    use std::time::{Duration, Instant};
    let psk = Dek::generate().lan_psk();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let server = thread::spawn(move || {
        let (mut s, _) = listener.accept().unwrap();
        let _ = s.write_all(&[0xFF, 0xFF]);
        for _ in 0..30 {
            if s.write_all(&[0]).is_err() {
                break;
            }
            thread::sleep(Duration::from_millis(100));
        }
    });
    let s = TcpStream::connect(addr).unwrap();
    let t = Instant::now();
    let r = SecureChannel::connect_within(
        s,
        &psk,
        "cli",
        Instant::now() + Duration::from_millis(500),
        Duration::from_secs(5),
    );
    assert!(r.is_err());
    assert!(
        t.elapsed() < Duration::from_millis(1500),
        "{:?}",
        t.elapsed()
    );
    server.join().unwrap();
}

#[test]
fn busy_roundtrips_without_attachment() {
    let m = Msg::Busy { id: "i1".into() };
    let b = crate::frame::encode(&m).unwrap();
    assert_eq!(
        crate::frame::read_frame(&mut std::io::Cursor::new(b)).unwrap(),
        m
    );
}
