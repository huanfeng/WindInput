use super::*;
use std::io::Cursor;

fn clip() -> Msg {
    Msg::Clip(ClipItem {
        id: "d1-1700000000000-ab".into(),
        from: "d1".into(),
        ts: 1_700_000_000_000,
        text: "账号 abc".into(),
    })
}

fn roundtrip(m: &Msg) -> Msg {
    let bytes = encode(m).unwrap();
    read_frame(&mut Cursor::new(bytes)).unwrap()
}

#[test]
fn every_variant_roundtrips() {
    let msgs = [
        clip(),
        Msg::ImageOffer(ImageOffer {
            id: "i1".into(),
            from: "d2".into(),
            ts: 5,
            size: 1234,
            thumb_png: vec![0x89, b'P', b'N', b'G', 0, 255],
            direct: false,
        }),
        Msg::ImageOffer(ImageOffer {
            id: "i2".into(),
            from: "d2".into(),
            ts: 6,
            size: 99,
            thumb_png: Vec::new(),
            direct: true,
        }),
        Msg::ImageGet { id: "i1".into() },
        Msg::ImageChunk {
            id: "i1".into(),
            offset: 30_000,
            total: 100_000,
            bytes: (0..=255u8).cycle().take(70_000).collect(),
        },
        Msg::Ack { id: "x".into() },
        Msg::Ping,
    ];
    for m in &msgs {
        assert_eq!(&roundtrip(m), m);
    }
}

fn chunk(offset: u64, total: u64, len: usize) -> Msg {
    Msg::ImageChunk {
        id: "big".into(),
        offset,
        total,
        bytes: vec![7u8; len],
    }
}

#[test]
fn full_image_chunk_fits_in_a_frame() {
    // 二进制不走 JSON：帧体只比一块多一点头部；整张大小只受 `total` 声明约束，不受帧上限。
    let m = chunk(196 << 20, 200 << 20, MAX_IMAGE_CHUNK);
    let bytes = encode(&m).unwrap();
    assert!(bytes.len() < MAX_IMAGE_CHUNK + 1024);
    assert_eq!(read_frame(&mut Cursor::new(bytes)).unwrap(), m);
}

/// 块为空、超过块上限、越过声明总量：解码即拒。
#[test]
fn bad_image_chunks_are_frame_errors() {
    for m in [
        chunk(0, 10, 0),
        chunk(0, 16 << 20, MAX_IMAGE_CHUNK + 1),
        chunk(8, 10, 3),
        chunk(u64::MAX, u64::MAX, 1),
    ] {
        let bytes = encode(&m).unwrap();
        assert!(
            matches!(read_frame(&mut Cursor::new(bytes)), Err(LanError::Frame)),
            "{m:?}"
        );
    }
}

#[test]
fn oversize_frame_rejected() {
    // 只给出声明 13 MiB 的长度头：必须在读取/分配帧体之前拒绝。
    let header = (13u32 * 1024 * 1024).to_be_bytes();
    assert!(matches!(
        read_frame(&mut Cursor::new(header.to_vec())),
        Err(LanError::TooLarge)
    ));
}

#[test]
fn oversize_message_not_encoded() {
    let m = chunk(0, 13 << 20, 13 << 20);
    assert!(matches!(encode(&m), Err(LanError::TooLarge)));
}

#[test]
fn garbage_body_is_frame_error() {
    let mut bytes = 6u32.to_be_bytes().to_vec();
    bytes.extend_from_slice(&[0, 0, 0, 2, b'{', b'x']);
    assert!(matches!(
        read_frame(&mut Cursor::new(bytes)),
        Err(LanError::Frame)
    ));
}

#[test]
fn inner_json_length_beyond_body_is_frame_error() {
    let mut bytes = 4u32.to_be_bytes().to_vec();
    bytes.extend_from_slice(&100u32.to_be_bytes());
    assert!(matches!(
        read_frame(&mut Cursor::new(bytes)),
        Err(LanError::Frame)
    ));
}

#[test]
fn truncated_body_is_io_error() {
    let mut bytes = encode(&clip()).unwrap();
    bytes.truncate(bytes.len() - 3);
    assert!(matches!(
        read_frame(&mut Cursor::new(bytes)),
        Err(LanError::Io(_))
    ));
}

/// 手工拼一帧（绕过 encode 的检查）。
fn raw_frame(json: &[u8], att: &[u8]) -> Vec<u8> {
    let body = 4 + json.len() + att.len();
    let mut out = (body as u32).to_be_bytes().to_vec();
    out.extend_from_slice(&(json.len() as u32).to_be_bytes());
    out.extend_from_slice(json);
    out.extend_from_slice(att);
    out
}

#[test]
fn oversize_thumbnail_rejected() {
    let json = br#"{"t":"image_offer","id":"i","from":"d","ts":1,"size":9}"#;
    let ok = raw_frame(json, &vec![1u8; MAX_THUMB]);
    assert!(read_frame(&mut Cursor::new(ok)).is_ok());
    let big = raw_frame(json, &vec![1u8; MAX_THUMB + 1]);
    assert!(matches!(
        read_frame(&mut Cursor::new(big)),
        Err(LanError::Frame)
    ));
}

#[test]
fn debug_never_prints_content() {
    let c = ClipItem {
        id: "id1".into(),
        from: "d1".into(),
        ts: 1,
        text: "secret".into(),
    };
    let s = format!("{c:?}");
    assert!(!s.contains("secret"), "{s}");
    assert!(s.contains("id1") && s.contains("d1"), "{s}");
    let s = format!("{:?}", Msg::Clip(c));
    assert!(!s.contains("secret"), "{s}");

    let data = Msg::ImageChunk {
        id: "i".into(),
        offset: 0,
        total: 3,
        bytes: vec![0xAB; 3],
    };
    let s = format!("{data:?}");
    assert!(!s.contains("171") && !s.contains("AB"), "{s}");
    let offer = ImageOffer {
        id: "i".into(),
        from: "d".into(),
        ts: 1,
        size: 3,
        thumb_png: vec![0xAB; 3],
        direct: false,
    };
    let s = format!("{offer:?}");
    assert!(!s.contains("171") && !s.contains("AB"), "{s}");
}

/// 不带 `direct` 的图片预告（广播的）按非定向解出。
#[test]
fn image_offer_without_direct_field_is_broadcast() {
    let json = br#"{"t":"image_offer","id":"i","from":"d","ts":1,"size":3}"#;
    let mut body = (json.len() as u32).to_be_bytes().to_vec();
    body.extend_from_slice(json);
    match decode_body(&body).unwrap() {
        Msg::ImageOffer(o) => assert!(!o.direct),
        m => panic!("{m:?}"),
    }
}

fn file_offer(kind: FileKind, thumb: Vec<u8>) -> FileOffer {
    FileOffer {
        id: "f1".into(),
        from: "d1".into(),
        ts: 7,
        name: "报告.pdf".into(),
        size: 1234,
        mime: "application/pdf".into(),
        kind,
        thumb_png: thumb,
    }
}

fn decoded(o: FileOffer) -> Result<Msg, LanError> {
    read_frame(&mut Cursor::new(encode(&Msg::FileOffer(o)).unwrap()))
}

#[test]
fn file_offer_roundtrip() {
    for kind in [FileKind::File, FileKind::Image, FileKind::Text] {
        for thumb in [Vec::new(), vec![0x89, b'P', 0, 255]] {
            let m = Msg::FileOffer(file_offer(kind, thumb));
            assert_eq!(roundtrip(&m), m);
        }
    }
}

#[test]
fn file_offer_rejects_oversize_name() {
    let mut o = file_offer(FileKind::File, Vec::new());
    o.name = "a".repeat(MAX_FILE_NAME);
    assert!(decoded(o.clone()).is_ok());
    o.name = "a".repeat(MAX_FILE_NAME + 1);
    assert!(matches!(decoded(o), Err(LanError::Frame)));
}

#[test]
fn file_offer_rejects_oversize_mime() {
    let mut o = file_offer(FileKind::File, Vec::new());
    o.mime = "a".repeat(MAX_MIME);
    assert!(decoded(o.clone()).is_ok());
    o.mime = "a".repeat(MAX_MIME + 1);
    assert!(matches!(decoded(o), Err(LanError::Frame)));
}

#[test]
fn file_offer_rejects_zero_or_over_max_size() {
    let mut o = file_offer(FileKind::File, Vec::new());
    o.size = MAX_FILE;
    assert!(decoded(o.clone()).is_ok());
    for bad in [0, MAX_FILE + 1] {
        o.size = bad;
        assert!(matches!(decoded(o.clone()), Err(LanError::Frame)));
    }
}

#[test]
fn file_offer_thumb_over_max_thumb_rejected() {
    assert!(decoded(file_offer(FileKind::Image, vec![1; MAX_THUMB])).is_ok());
    assert!(matches!(
        decoded(file_offer(FileKind::Image, vec![1; MAX_THUMB + 1])),
        Err(LanError::Frame)
    ));
}

#[test]
fn file_offer_debug_hides_thumb_and_name_content() {
    let mut o = file_offer(FileKind::Image, vec![0xAB; 3]);
    o.name = "机密名字.png".into();
    let s = format!("{:?}", Msg::FileOffer(o));
    assert!(
        !s.contains("机密") && !s.contains("171") && !s.contains("AB"),
        "{s}"
    );
    assert!(
        s.contains("f1") && s.contains("d1") && s.contains("1234") && s.contains("Image"),
        "{s}"
    );
}

fn reject(reason: String) -> Msg {
    Msg::Reject {
        id: "r1".into(),
        reason,
    }
}

#[test]
fn reject_roundtrip() {
    let m = reject("磁盘空间不足".into());
    let back = read_frame(&mut Cursor::new(encode(&m).unwrap())).unwrap();
    assert_eq!(back, m);
}

#[test]
fn reject_reason_limit_128_bytes() {
    let ok = reject("a".repeat(MAX_REJECT_REASON));
    assert_eq!(
        read_frame(&mut Cursor::new(encode(&ok).unwrap())).unwrap(),
        ok
    );
    let bad = reject("a".repeat(MAX_REJECT_REASON + 1));
    assert!(matches!(
        read_frame(&mut Cursor::new(encode(&bad).unwrap())),
        Err(LanError::Frame)
    ));
}

#[test]
fn reject_debug_hides_reason() {
    let s = format!("{:?}", reject("机密原因".into()));
    assert!(!s.contains("机密"), "{s}");
    assert!(s.contains("r1") && s.contains("12"), "{s}");
}

fn raw(json: &str, att: &[u8]) -> Vec<u8> {
    let mut body = (json.len() as u32).to_be_bytes().to_vec();
    body.extend_from_slice(json.as_bytes());
    body.extend_from_slice(att);
    body
}

#[test]
fn unknown_type_decodes_to_unknown_with_id() {
    let m = decode_body(&raw(r#"{"t":"hologram","id":"h1","depth":9}"#, b"blob")).unwrap();
    assert_eq!(
        m,
        Msg::Unknown {
            t: "hologram".into(),
            id: Some("h1".into())
        }
    );
}

#[test]
fn unknown_type_without_usable_id_has_none() {
    for j in [
        r#"{"t":"weather"}"#,
        r#"{"t":"weather","id":5}"#,
        r#"{"t":"weather","id":""}"#,
    ] {
        assert_eq!(
            decode_body(&raw(j, &[])).unwrap(),
            Msg::Unknown {
                t: "weather".into(),
                id: None
            },
            "{j}"
        );
    }
    let long = "i".repeat(MAX_REJECT_REASON + 1);
    let j = format!(r#"{{"t":"w","id":"{long}"}}"#);
    assert!(matches!(
        decode_body(&raw(&j, &[])).unwrap(),
        Msg::Unknown { id: None, .. }
    ));
}

#[test]
fn unknown_type_name_is_truncated() {
    let j = format!(r#"{{"t":"{}"}}"#, "界".repeat(100));
    let Msg::Unknown { t, .. } = decode_body(&raw(&j, &[])).unwrap() else {
        panic!("应为 Unknown");
    };
    assert!(t.len() <= 64 && !t.is_empty());
}

#[test]
fn unknown_is_never_encoded() {
    let m = Msg::Unknown {
        t: "x".into(),
        id: None,
    };
    assert!(matches!(encode(&m), Err(LanError::Frame)));
}

#[test]
fn known_type_with_extra_fields_still_decodes() {
    let m = decode_body(&raw(r#"{"t":"ack","id":"a","future":true}"#, &[])).unwrap();
    assert_eq!(m, Msg::Ack { id: "a".into() });
}

#[test]
fn reject_code_helper_splits_machine_codes() {
    assert_eq!(reject_code(REJECT_UNSUPPORTED), Some("unsupported"));
    assert_eq!(reject_code(REJECT_TEXT_OFF), Some("text_off"));
    assert_eq!(reject_code(REJECT_FILES_OFF), Some("files_off"));
    assert_eq!(reject_code("对方已拒绝"), None);
}

#[test]
fn json_without_t_is_still_a_frame_error() {
    assert!(matches!(
        decode_body(&raw(r#"{"id":"a"}"#, &[])),
        Err(LanError::Frame)
    ));
    assert!(matches!(
        decode_body(&raw("not json", &[])),
        Err(LanError::Frame)
    ));
}
