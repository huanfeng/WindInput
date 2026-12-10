use super::*;

const PLAIN: CopyFlags = CopyFlags { excluded: false };
const EXCLUDED: CopyFlags = CopyFlags { excluded: true };

/// 出现的标记格式及其值 → 期望。
type WinCase<'a> = (&'a [(&'a str, Option<u32>)], CopyFlags);

#[test]
fn windows_markers() {
    let cases: &[WinCase] = &[
        (&[], PLAIN),
        // 只要出现就排除，值无所谓
        (&[(WIN_EXCLUDE_MONITOR, None)], EXCLUDED),
        (&[(WIN_EXCLUDE_MONITOR, Some(1))], EXCLUDED),
        // 历史 / 云剪贴板：值 0 排除，非 0 照常
        (&[(WIN_CAN_HISTORY, Some(0))], EXCLUDED),
        (&[(WIN_CAN_HISTORY, Some(1))], PLAIN),
        (&[(WIN_CAN_CLOUD, Some(0))], EXCLUDED),
        (&[(WIN_CAN_CLOUD, Some(1))], PLAIN),
        // 出现但读不出值：按排除处理（宁可不发）
        (&[(WIN_CAN_HISTORY, None)], EXCLUDED),
        (&[(WIN_CAN_CLOUD, None)], EXCLUDED),
        (
            &[(WIN_CAN_HISTORY, Some(1)), (WIN_CAN_CLOUD, Some(0))],
            EXCLUDED,
        ),
        // 无关格式不影响
        (&[("HTML Format", Some(0))], PLAIN),
    ];
    for (present, want) in cases {
        assert_eq!(classify_windows(present), *want, "{present:?}");
    }
}

#[test]
fn macos_markers() {
    let cases: &[(&[&str], CopyFlags)] = &[
        (&[], PLAIN),
        (&["public.utf8-plain-text"], PLAIN),
        (&["public.utf8-plain-text", MAC_CONCEALED], EXCLUDED),
        (&[MAC_TRANSIENT, "public.utf8-plain-text"], EXCLUDED),
        (&[MAC_AUTO_GENERATED], EXCLUDED),
        (&["org.nspasteboard.SomethingElse"], PLAIN),
    ];
    for (types, want) in cases {
        assert_eq!(classify_macos(types), *want, "{types:?}");
    }
}

#[test]
fn x11_markers() {
    let text = &["TARGETS", "UTF8_STRING"][..];
    let hinted = &["TARGETS", "UTF8_STRING", X11_PASSWORD_HINT][..];
    assert_eq!(classify_x11(text, None), PLAIN);
    assert!(!x11_needs_hint(text));
    assert!(x11_needs_hint(hinted));
    assert_eq!(classify_x11(hinted, Some(b"secret")), EXCLUDED);
    assert_eq!(classify_x11(hinted, Some(b"secret\0")), EXCLUDED);
    // 有标记但值不是 secret：照常
    assert_eq!(classify_x11(hinted, Some(b"other")), PLAIN);
    // 有标记但读不出值：宁可不发
    assert_eq!(classify_x11(hinted, None), EXCLUDED);
}

#[test]
fn x11_text_target_preference() {
    assert_eq!(
        x11_text_target(&["TARGETS", "STRING", "UTF8_STRING"]),
        Some("UTF8_STRING")
    );
    assert_eq!(
        x11_text_target(&["text/plain;charset=utf-8"]),
        Some("text/plain;charset=utf-8")
    );
    // 只有 Latin-1 的 STRING、图片等：不读
    assert_eq!(x11_text_target(&["STRING", "image/png"]), None);
    assert_eq!(x11_text_target(&[]), None);
}

#[test]
fn utf16_text_stops_at_nul_and_caps_length() {
    let units: Vec<u16> = "你好a".encode_utf16().chain([0, 98]).collect();
    assert_eq!(utf16_text(&units).as_deref(), Some("你好a"));
    let none: Vec<u16> = "abc".encode_utf16().collect();
    assert_eq!(utf16_text(&none).as_deref(), Some("abc"));
    // UTF-16 单元数超过上限时 UTF-8 必然更长：不解码
    let long = vec![b'a' as u16; MAX_TEXT + 1];
    assert_eq!(utf16_text(&long), None);
    let max = vec![b'a' as u16; MAX_TEXT];
    assert_eq!(utf16_text(&max).map(|s| s.len()), Some(MAX_TEXT));
}

#[test]
fn utf8_text_caps_length() {
    assert_eq!(utf8_text(b"hi\0").as_deref(), Some("hi"));
    assert_eq!(utf8_text(&vec![b'a'; MAX_TEXT + 1]), None);
    assert_eq!(utf8_text(&[0xff, b'a']).as_deref(), Some("\u{fffd}a"));
}

#[test]
fn crlf_for_windows_writes() {
    assert_eq!(to_crlf(""), "");
    assert_eq!(to_crlf("a\nb"), "a\r\nb");
    // 已有的 \r\n 不重复转换，孤立的 \r 不动
    assert_eq!(to_crlf("a\r\nb"), "a\r\nb");
    assert_eq!(to_crlf("\na\nb\r\nc\n"), "\r\na\r\nb\r\nc\r\n");
    assert_eq!(to_crlf("a\rb"), "a\rb");
}

#[test]
fn crlf_normalized_on_windows_reads() {
    assert_eq!(from_crlf(""), "");
    assert_eq!(from_crlf("a\r\nb"), "a\nb");
    assert_eq!(from_crlf("a\r\nb\nc\r\n"), "a\nb\nc\n");
    assert_eq!(from_crlf("a\rb"), "a\rb");
}

/// 写入转换后再读出归一化，得到的正是写入前的原文（引擎登记的指纹仍对得上）。
#[test]
fn crlf_roundtrip_keeps_hash() {
    use crate::clip::filter::text_hash;
    for t in ["", "一行", "a\nb", "\n\n", "末尾\n", "a\rb\n"] {
        let back = from_crlf(&to_crlf(t));
        assert_eq!(back, t);
        assert_eq!(text_hash(&back), text_hash(t));
    }
}
