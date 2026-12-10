//! 兼容夹具：伪造「旧基线对端」与「未来对端」，验证版本与能力底座（docs/design/sync-lan-compat.md）。

use super::*;
use crate::proto::{Caps, Hello};
use crate::{ClipItem, Msg};
use std::net::{TcpListener, TcpStream};
use std::thread;
use wind_sync::Dek;

fn hello(dev: &str, proto: u16, min: u16, caps: &[&str]) -> Hello {
    Hello {
        dev: dev.into(),
        proto,
        min,
        caps: Caps::from_tokens(caps),
    }
}

/// accept 端（本机，给定 Hello）与 connect 端（对端，载荷原样给定）各握手一次。
fn handshake(
    local: Hello,
    peer_view: Hello,
    peer_payload: &[u8],
) -> (
    Result<SecureChannel, LanError>,
    Result<SecureChannel, LanError>,
) {
    let psk = Dek::generate().lan_psk();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let p2 = psk.clone();
    let server = thread::spawn(move || {
        let (s, _) = listener.accept().unwrap();
        SecureChannel::accept(s, &p2, local)
    });
    let client = SecureChannel::connect_payload(
        TcpStream::connect(addr).unwrap(),
        &psk,
        &peer_view,
        peer_payload,
    );
    (server.join().unwrap(), client)
}

/// 一帧明文：长度头 + JSON + 附件。
fn raw_frame(json: &str, att: &[u8]) -> Vec<u8> {
    let body = 4 + json.len() + att.len();
    let mut out = (body as u32).to_be_bytes().to_vec();
    out.extend_from_slice(&(json.len() as u32).to_be_bytes());
    out.extend_from_slice(json.as_bytes());
    out.extend_from_slice(att);
    out
}

fn clip(id: &str) -> Msg {
    Msg::Clip(ClipItem {
        id: id.into(),
        from: "d".into(),
        ts: 1,
        text: "t".into(),
    })
}

#[test]
fn baseline_peer_without_caps_is_treated_as_text_only() {
    let payload = br#"{"dev":"old","proto":1,"min":1}"#;
    let (server, client) = handshake(Hello::local("me"), hello("old", 1, 1, &[]), payload);
    let (server, _client) = (server.unwrap(), client.unwrap());
    let h = server.peer_hello();
    assert_eq!(h, &hello("old", 1, 1, &["text"]));
    assert_eq!(server.peer_dev(), "old");
}

#[test]
fn baseline_peer_with_bare_dev_only_defaults_everything() {
    let (server, client) = handshake(
        Hello::local("me"),
        hello("old", 1, 1, &[]),
        br#"{"dev":"old"}"#,
    );
    let (server, _c) = (server.unwrap(), client.unwrap());
    assert_eq!(server.peer_hello(), &hello("old", 1, 1, &["text"]));
}

#[test]
fn peer_hello_carries_declared_version_and_caps() {
    let (server, client) = handshake(
        Hello::local("me"),
        Hello::local("pc"),
        &Hello::local("pc").encode().unwrap(),
    );
    let (server, client) = (server.unwrap(), client.unwrap());
    assert_eq!(server.peer_hello(), &hello("pc", 1, 1, &["text", "files"]));
    assert_eq!(client.peer_hello(), &hello("me", 1, 1, &["text", "files"]));
}

#[test]
fn future_peer_unknown_fields_and_messages_do_not_break_channel() {
    let payload = br#"{"dev":"fut","proto":3,"min":1,"caps":["text","files","teleport"],"shiny":{"x":[1,2]}}"#;
    let (server, client) = handshake(Hello::local("me"), hello("fut", 3, 1, &[]), payload);
    let (mut server, mut client) = (server.unwrap(), client.unwrap());
    let h = server.peer_hello();
    assert_eq!((h.proto, h.min), (3, 1));
    assert!(h.caps.contains("teleport") && h.caps.contains("files"));

    // 已知消息带额外字段 / 未知类型带 id（含附件）/ 未知类型无 id / 随后的已知消息
    let clip_extra = r#"{"t":"clip","id":"c1","from":"d","ts":1,"text":"t","color":"red"}"#;
    client.write_plain(&raw_frame(clip_extra, &[])).unwrap();
    client
        .write_plain(&raw_frame(
            r#"{"t":"hologram","id":"h1","depth":9}"#,
            b"blob",
        ))
        .unwrap();
    client
        .write_plain(&raw_frame(r#"{"t":"weather","temp":3}"#, &[]))
        .unwrap();
    client.send(&clip("c2")).unwrap();

    assert_eq!(server.recv().unwrap(), clip("c1"));
    assert_eq!(
        server.recv().unwrap(),
        Msg::Unknown {
            t: "hologram".into(),
            id: Some("h1".into())
        }
    );
    assert_eq!(
        server.recv().unwrap(),
        Msg::Unknown {
            t: "weather".into(),
            id: None
        }
    );
    assert_eq!(
        server.recv().unwrap(),
        clip("c2"),
        "同一通道上随后的已知消息照常"
    );
}

#[test]
fn peer_requiring_newer_version_gives_incompatible_on_both_sides() {
    let payload = Hello {
        proto: 2,
        min: 2,
        ..hello("new", 2, 2, &["text"])
    }
    .encode()
    .unwrap();
    let (server, client) = handshake(Hello::local("me"), hello("new", 2, 2, &["text"]), &payload);
    for r in [server, client] {
        let e = r.unwrap_err();
        assert!(matches!(e, LanError::Incompatible { .. }), "{e:?}");
        assert_eq!(e.to_string(), "对方版本不兼容，请升级清风输入法");
    }
}

#[test]
fn local_no_longer_supporting_old_peer_gives_incompatible_on_both_sides() {
    // 本机是 v2 且最低只认 v2；对端是 v1 的旧版
    let local = hello("me", 2, 2, &["text"]);
    let old = hello("old", 1, 1, &["text"]);
    let (server, client) = handshake(local, old.clone(), &old.encode().unwrap());
    for r in [server, client] {
        match r.unwrap_err() {
            LanError::Incompatible { .. } => {}
            e => panic!("{e:?}"),
        }
    }
}

#[test]
fn newer_but_still_compatible_peer_connects() {
    // 对端 v5 但最低仍认 v1：能连
    let new = hello("new", 5, 1, &["text", "z"]);
    let (server, client) = handshake(Hello::local("me"), new.clone(), &new.encode().unwrap());
    assert!(server.is_ok() && client.is_ok());
}

#[test]
fn incompatible_error_reports_peer_numbers() {
    let new = hello("new", 7, 4, &["text"]);
    let (server, _client) = handshake(Hello::local("me"), new.clone(), &new.encode().unwrap());
    assert!(matches!(
        server.unwrap_err(),
        LanError::Incompatible {
            peer_proto: 7,
            peer_min: 4
        }
    ));
}

#[test]
fn bad_hello_payload_is_frame_error() {
    let (server, _client) = handshake(Hello::local("me"), hello("x", 1, 1, &[]), b"raw-dev-bytes");
    assert!(matches!(server.unwrap_err(), LanError::Frame));
}
