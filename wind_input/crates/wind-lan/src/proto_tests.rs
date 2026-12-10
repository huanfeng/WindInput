use super::*;

#[test]
fn caps_roundtrip_as_string_array() {
    let c = Caps::from_tokens(["files", "text"]);
    assert_eq!(serde_json::to_string(&c).unwrap(), r#"["files","text"]"#);
    let back: Caps = serde_json::from_str(r#"["text","files"]"#).unwrap();
    assert_eq!(back, c);
}

#[test]
fn caps_keep_unknown_tokens_and_drop_garbage() {
    let c: Caps = serde_json::from_str(r#"["text","teleport","","a,b","带中文"]"#).unwrap();
    assert!(c.contains("teleport"));
    assert_eq!(c.iter().count(), 2, "{c:?}");
    let long = "x".repeat(MAX_TOKEN + 1);
    assert!(!Caps::from_tokens([long.as_str()]).contains(&long));
}

#[test]
fn caps_csv_roundtrip() {
    let c = Caps::from_tokens(["text", "files", "teleport"]);
    assert_eq!(c.to_csv(), "files,teleport,text");
    assert_eq!(Caps::from_csv(&c.to_csv()), c);
    assert_eq!(Caps::from_csv(""), Caps::default());
}

#[test]
fn hello_missing_fields_default_to_baseline() {
    let h = Hello::decode(br#"{"dev":"old"}"#).unwrap();
    assert_eq!((h.proto, h.min), (1, 1));
    assert_eq!(h.caps, Caps::baseline());
}

#[test]
fn hello_explicit_empty_caps_stay_empty() {
    let h = Hello::decode(br#"{"dev":"x","caps":[]}"#).unwrap();
    assert_eq!(h.caps, Caps::default());
}

#[test]
fn hello_ignores_unknown_fields() {
    let h = Hello::decode(br#"{"dev":"f","proto":3,"min":1,"caps":["text","z"],"new":{"a":[1]}}"#)
        .unwrap();
    assert_eq!((h.dev.as_str(), h.proto, h.min), ("f", 3, 1));
    assert!(h.caps.contains("z"));
}

#[test]
fn hello_encode_decode_roundtrip() {
    let h = Hello::local("pc-a");
    assert_eq!(Hello::decode(&h.encode().unwrap()).unwrap(), h);
}

#[test]
fn hello_without_dev_or_bad_json_is_frame_error() {
    assert!(matches!(
        Hello::decode(br#"{"proto":1}"#),
        Err(LanError::Frame)
    ));
    assert!(matches!(Hello::decode(b"pc-a"), Err(LanError::Frame)));
}

fn h(proto: u16, min: u16) -> Hello {
    Hello {
        dev: "d".into(),
        proto,
        min,
        caps: Caps::baseline(),
    }
}

#[test]
fn compat_rules_are_symmetric() {
    // 对方要求更新的版本
    assert!(h(1, 1).check_compat(&h(2, 2)).is_err());
    // 本机不再兼容对方
    assert!(h(2, 2).check_compat(&h(1, 1)).is_err());
    // 对方更新但仍兼容本机；本机更新但仍兼容对方
    assert!(h(1, 1).check_compat(&h(2, 1)).is_ok());
    assert!(h(2, 1).check_compat(&h(1, 1)).is_ok());
    assert!(h(1, 1).check_compat(&h(1, 1)).is_ok());
}

#[test]
fn incompatible_message_is_fixed() {
    let e = h(1, 1).check_compat(&h(3, 2)).unwrap_err();
    assert_eq!(e.to_string(), "对方版本不兼容，请升级清风输入法");
    assert!(matches!(
        e,
        LanError::Incompatible {
            peer_proto: 3,
            peer_min: 2
        }
    ));
}
