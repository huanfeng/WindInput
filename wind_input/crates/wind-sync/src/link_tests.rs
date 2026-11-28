use super::*;

fn sample() -> LinkPayload {
    LinkPayload {
        v: VERSION,
        backend: Backend::S3 {
            endpoint: "https://s3.example.com".into(),
            region: "auto".into(),
            bucket: "b".into(),
            prefix: "wind".into(),
            access_key_id: "AK".into(),
            path_style: true,
        },
        skip_cert_verify: true,
        secret: Some("口令里的 secret".into()),
        key: Dek::generate().to_key_string(),
    }
}

fn plain_link(json: &Value) -> String {
    format!("{PREFIX}{}", armor(&serde_json::to_vec(json).unwrap()))
}

#[test]
fn plain_round_trip() {
    let p = sample();
    let link = encode(&p, None);
    assert!(
        link.starts_with(PREFIX) && !link.contains(ENC_TAG),
        "{link}"
    );
    assert_eq!(decode(&link, None).unwrap(), p);
    // 明文链接带了口令也照常解析
    assert_eq!(decode(&link, Some("x")).unwrap(), p);
    assert_eq!(
        encode(&p, Some("  ")),
        format!("{PREFIX}{}", &link[PREFIX.len()..])
    );
}

#[test]
fn passphrase_round_trip_and_errors() {
    let p = LinkPayload {
        secret: None,
        ..sample()
    };
    let link = encode(&p, Some("芝麻开门"));
    assert!(link.starts_with(&format!("{PREFIX}{ENC_TAG}")), "{link}");
    assert_eq!(decode(&link, Some(" 芝麻开门 ")).unwrap(), p);
    assert_eq!(decode(&link, None), Err(LinkError::NeedPassphrase));
    assert_eq!(decode(&link, Some("")), Err(LinkError::NeedPassphrase));
    assert_eq!(
        decode(&link, Some("芝麻关门")),
        Err(LinkError::BadPassphrase)
    );
    // 同一内容两次加密结果不同（随机盐与 nonce）
    assert_ne!(link, encode(&p, Some("芝麻开门")));
}

#[test]
fn truncated_links_are_rejected() {
    let plain = encode(&sample(), None);
    for cut in [PREFIX.len(), PREFIX.len() + 5, plain.len() - 7] {
        assert_eq!(
            decode(&plain[..cut], None),
            Err(LinkError::Broken),
            "cut {cut}"
        );
    }
    let enc = encode(&sample(), Some("p"));
    assert_eq!(
        decode(&enc[..PREFIX.len() + ENC_TAG.len() + 20], Some("p")),
        Err(LinkError::Broken),
        "短于盐 + nonce + 校验"
    );
    // 截断、改坏一个字符都先被校验拦下，报不完整而不是口令不对；不带口令也先报不完整，不让用户白输口令
    for cut in 1..12 {
        let r = decode(&enc[..enc.len() - cut], Some("p"));
        assert_eq!(r, Err(LinkError::Broken), "截掉 {cut} 个字符");
        let r = decode(&enc[..enc.len() - cut], None);
        assert_eq!(r, Err(LinkError::Broken), "无口令截掉 {cut} 个字符");
    }
    assert_eq!(
        decode(&enc[..PREFIX.len() + ENC_TAG.len() + 20], None),
        Err(LinkError::Broken),
        "无口令且短于盐 + nonce + 校验"
    );
    assert_eq!(
        decode(&enc, None),
        Err(LinkError::NeedPassphrase),
        "完整的才要口令"
    );
    for at in [
        PREFIX.len() + ENC_TAG.len() + 2,
        enc.len() / 2,
        enc.len() - 3,
    ] {
        let mut b = enc.clone().into_bytes();
        b[at] = if b[at] == b'A' { b'B' } else { b'A' };
        let bad = String::from_utf8(b).unwrap();
        assert_eq!(
            decode(&bad, Some("p")),
            Err(LinkError::Broken),
            "改坏第 {at} 个字符"
        );
        let mut b = plain.clone().into_bytes();
        let at = at.min(plain.len() - 2);
        b[at] = if b[at] == b'A' { b'B' } else { b'A' };
        let bad = String::from_utf8(b).unwrap();
        assert_eq!(
            decode(&bad, None),
            Err(LinkError::Broken),
            "明文改坏第 {at} 个字符"
        );
    }
    // 不认可点击的 windinput:// 形式
    assert_eq!(
        decode(
            &format!("windinput://sync#{}", &plain[PREFIX.len()..]),
            None
        ),
        Err(LinkError::Broken)
    );
    assert_eq!(decode("", None), Err(LinkError::Broken));
}

#[test]
fn newer_versions_are_reported() {
    let mut j = serde_json::to_value(sample()).unwrap();
    j["v"] = 2.into();
    j["backend"] = serde_json::json!({ "type": "future" });
    assert_eq!(decode(&plain_link(&j), None), Err(LinkError::TooNew));
    assert_eq!(
        decode(&format!("{PREFIX}e2.AAAA"), None),
        Err(LinkError::TooNew)
    );
    j["v"] = 0.into();
    assert_eq!(decode(&plain_link(&j), None), Err(LinkError::Broken));
}

#[test]
fn malformed_contents_are_broken() {
    let mut j = serde_json::to_value(sample()).unwrap();
    j["key"] = "not-a-key".into();
    assert_eq!(decode(&plain_link(&j), None), Err(LinkError::Broken));
    let j = serde_json::json!({ "v": 1 });
    assert_eq!(decode(&plain_link(&j), None), Err(LinkError::Broken));
    assert_eq!(
        decode(&format!("{PREFIX}x.abc"), None),
        Err(LinkError::Broken)
    );
    assert_eq!(
        decode(&format!("{PREFIX}!!!!"), None),
        Err(LinkError::Broken)
    );
}

/// 去首尾空白与换行、中间插入的空格与零宽字符、前缀大小写、前后附带的文字与标点、补齐的 `=`。
#[test]
fn lenient_parsing() {
    let p = sample();
    let link = encode(&p, None);
    let body = &link[PREFIX.len()..];
    let (a, b) = body.split_at(body.len() / 2);
    let messy = format!("  我的同步配置：\n WindInput-SYNC#{a} \u{200b}\r\n　{b}==。 \n");
    assert_eq!(decode(&messy, None).unwrap(), p);

    let enc = encode(&p, Some("pw"));
    let spaced: String = enc
        .chars()
        .enumerate()
        .flat_map(|(i, c)| (i % 30 == 29).then_some(' ').into_iter().chain([c]))
        .collect();
    assert_eq!(decode(&spaced, Some("pw")).unwrap(), p);

    // 末尾粘上英文句号、句号加引号
    assert_eq!(decode(&format!("{link}."), None).unwrap(), p);
    assert_eq!(decode(&format!("“{enc}.”"), Some("pw")).unwrap(), p);
}

#[test]
fn encrypted_flag_without_decrypting() {
    assert!(!is_encrypted(&encode(&sample(), None)).unwrap());
    assert!(is_encrypted(&encode(&sample(), Some("12345678"))).unwrap());
    assert_eq!(is_encrypted("nope"), Err(LinkError::Broken));
    assert!(
        is_encrypted(&format!("{PREFIX}e2.AAAA")).unwrap(),
        "更新的加密格式也算加密"
    );
}

#[test]
fn error_codes_are_stable_and_distinct() {
    let all = [
        LinkError::Broken,
        LinkError::NeedPassphrase,
        LinkError::BadPassphrase,
        LinkError::TooNew,
    ];
    let codes: std::collections::BTreeSet<_> = all.iter().map(|e| e.code()).collect();
    assert_eq!(codes.len(), all.len());
    for e in all {
        assert!(!e.to_string().contains("链接"), "{e}");
    }
}

#[test]
fn debug_hides_secrets() {
    let p = sample();
    let s = format!("{p:?}");
    assert!(!s.contains("secret") && !s.contains(&p.key), "{s}");
}

#[test]
fn json_shape() {
    let p = LinkPayload {
        skip_cert_verify: false,
        secret: None,
        backend: Backend::Webdav {
            url: "https://dav.example.com/sync".into(),
            user: "u".into(),
        },
        ..sample()
    };
    let link = encode(&p, None);
    let j: Value = serde_json::from_slice(&unarmor(&link[PREFIX.len()..]).unwrap()).unwrap();
    assert_eq!(
        j,
        serde_json::json!({
            "v": 1,
            "backend": { "type": "webdav", "url": "https://dav.example.com/sync", "user": "u" },
            "key": p.key,
        })
    );
}

#[test]
fn unknown_backend_type_is_too_new() {
    let mut j = serde_json::to_value(sample()).unwrap();
    j["backend"] = serde_json::json!({ "type": "future_cloud", "account": "a***@b.com" });
    j.as_object_mut().unwrap().remove("secret");
    assert_eq!(decode(&plain_link(&j), None), Err(LinkError::TooNew));
    // 缺类型仍是损坏
    j["backend"] = serde_json::json!({ "url": "https://dav.example.com" });
    assert_eq!(decode(&plain_link(&j), None), Err(LinkError::Broken));
}

#[test]
fn official_payload_roundtrip_has_no_secret() {
    let p = LinkPayload {
        backend: Backend::Official {
            account_id: "u1".into(),
            account: "a***@example.com".into(),
        },
        secret: None,
        ..sample()
    };
    for pass in [None, Some("芝麻开门芝麻开门")] {
        let link = encode(&p, pass);
        assert_eq!(decode(&link, pass).unwrap(), p);
    }
    let raw = String::from_utf8(unarmor(&encode(&p, None)[PREFIX.len()..]).unwrap()).unwrap();
    assert!(!raw.contains("secret"), "{raw}");
}
