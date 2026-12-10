use super::*;

#[test]
fn roundtrip_and_aad_binding() {
    let d = Dek::generate().files_key();
    let c = seal(&d, ObjKind::Blob, "a", b"hello");
    assert_eq!(open(&d, ObjKind::Blob, "a", &c).unwrap(), b"hello");
    assert!(open(&d, ObjKind::Blob, "b", &c).is_err());
    assert!(open(&d, ObjKind::Manifest, "a", &c).is_err());
    assert!(open(&Dek::generate().files_key(), ObjKind::Blob, "a", &c).is_err());
    let mut bad = c.clone();
    *bad.last_mut().unwrap() ^= 1;
    assert!(open(&d, ObjKind::Blob, "a", &bad).is_err());
}

#[test]
fn nonce_is_random() {
    let d = Dek::generate().files_key();
    assert_ne!(
        seal(&d, ObjKind::Blob, "a", b"x"),
        seal(&d, ObjKind::Blob, "a", b"x")
    );
}

#[test]
fn meta_verify_right_and_wrong_key() {
    let d = Dek::generate();
    let m = Meta::from_json(&Meta::new(&d).to_json()).unwrap();
    assert_eq!(m.format, 2);
    assert!(m.verify(&d));
    assert!(!m.verify(&Dek::generate()));
}

#[test]
fn unknown_meta_format_is_unsupported() {
    let v3 = br#"{"format":3,"check":"x"}"#;
    assert_eq!(Meta::from_json(v3), Err(CryptoError::UnsupportedMeta));
    assert_eq!(Meta::from_json(b"junk"), Err(CryptoError::UnsupportedMeta));
}

#[test]
fn key_string_roundtrip_shape_and_tolerant_parse() {
    let d = Dek::generate();
    let s = d.to_key_string();
    assert_eq!(s.len(), 52 + 12);
    assert!(s.split('-').all(|g| g.len() == 4));
    assert_eq!(s, s.to_lowercase());
    assert_eq!(Dek::from_key_string(&s).unwrap(), d);
    let messy = format!("  {}\n--{} ", s.to_uppercase().replace('-', " - "), "");
    assert_eq!(Dek::from_key_string(&messy).unwrap(), d);
    assert_eq!(Dek::from_key_string(&s.replace('-', "")).unwrap(), d);
}

#[test]
fn key_string_rejects_bad_length_and_alphabet() {
    let s = Dek::generate().to_key_string();
    assert!(Dek::from_key_string("").is_err());
    assert!(Dek::from_key_string(&s[..s.len() - 5]).is_err());
    assert!(Dek::from_key_string(&format!("{s}aaaa")).is_err());
    // base32 字母表不含 1 8 9 0
    assert!(Dek::from_key_string(&s.replacen(&s[..1], "1", 1)).is_err());
    assert!(Dek::from_key_string(&"0".repeat(52)).is_err());
}

#[test]
fn dek_base64_roundtrip_and_blob_id_stable() {
    let d = Dek::generate();
    assert_eq!(Dek::from_base64(&d.to_base64()).unwrap(), d);
    assert!(Dek::from_base64("abc").is_err());
    let h = content_hash(b"x");
    assert_eq!(blob_id(&d.files_key(), &h), blob_id(&d.files_key(), &h));
    assert_ne!(
        blob_id(&d.files_key(), &h),
        blob_id(&Dek::generate().files_key(), &h)
    );
}

#[test]
fn key_string_rejects_noncanonical_trailing_bits_and_accepts_wide_separators() {
    let d = Dek::generate();
    let s = d.to_key_string().replace('-', "");
    // 最后一个字符只有高 4 位有效：换成同高位、低位不同的字符即非规范编码
    let alphabet = "abcdefghijklmnopqrstuvwxyz234567";
    let last = s.chars().last().unwrap();
    let idx = alphabet.find(last).unwrap();
    assert_eq!(idx & 0b1111, 0, "规范编码的低 4 位为 0");
    let tampered = format!("{}{}", &s[..51], alphabet.chars().nth(idx | 1).unwrap());
    assert!(Dek::from_key_string(&tampered).is_err());
    // 全角 / 长连字符与全角空格
    let wide: String = s
        .as_bytes()
        .chunks(4)
        .map(|c| std::str::from_utf8(c).unwrap())
        .collect::<Vec<_>>()
        .join("－");
    assert_eq!(Dek::from_key_string(&wide).unwrap(), d);
    let mixed = format!(
        "{}—{}\u{3000}{}–{}",
        &s[..8],
        &s[8..20],
        &s[20..40],
        &s[40..]
    );
    assert_eq!(Dek::from_key_string(&mixed).unwrap(), d);
    // 长度错有自己的提示
    match Dek::from_key_string(&s[..51]) {
        Err(CryptoError::Format(m)) => assert!(m.contains("长度"), "{m}"),
        o => panic!("{o:?}"),
    }
}

const ALL: [Purpose; 5] = [
    Purpose::Files,
    Purpose::DevInfo,
    Purpose::Clip,
    Purpose::Xfer,
    Purpose::Lan,
];

#[test]
fn subkeys_are_pairwise_distinct_and_deterministic() {
    let d = Dek::generate();
    for (i, a) in ALL.iter().enumerate() {
        assert_eq!(d.derive(*a), d.derive(*a));
        for b in &ALL[i + 1..] {
            assert_ne!(d.derive(*a), d.derive(*b), "{a:?} 与 {b:?} 派生结果相同");
        }
    }
    assert_ne!(
        d.derive(Purpose::Files),
        Dek::generate().derive(Purpose::Files)
    );
}

#[test]
fn same_dek_on_two_devices_derives_same_subkeys() {
    let a = Dek::generate();
    let b = Dek::from_base64(&a.to_base64()).unwrap();
    for p in ALL {
        assert_eq!(a.derive(p), b.derive(p));
    }
    let c = seal(&a.files_key(), ObjKind::Blob, "x", b"hi");
    assert_eq!(open(&b.files_key(), ObjKind::Blob, "x", &c).unwrap(), b"hi");
}

#[test]
fn object_sealed_for_one_purpose_cannot_be_opened_by_another() {
    let d = Dek::generate();
    let c = seal(&d.devinfo_key(), ObjKind::DevInfo, "dev1", b"info");
    assert_eq!(
        open(&d.devinfo_key(), ObjKind::DevInfo, "dev1", &c).unwrap(),
        b"info"
    );
    assert!(open(&d.files_key(), ObjKind::DevInfo, "dev1", &c).is_err());
    assert!(open(&d.clip_key(), ObjKind::DevInfo, "dev1", &c).is_err());
    assert!(open(&d.devinfo_key(), ObjKind::Manifest, "dev1", &c).is_err());
    assert!(open(&d.devinfo_key(), ObjKind::DevInfo, "dev2", &c).is_err());
}

fn text(n: usize) -> Vec<u8> {
    "nihao\t你好\t100\n".repeat(n).into_bytes()
}

#[test]
fn compressible_blob_is_v2_smaller_and_roundtrips() {
    let d = Dek::generate().files_key();
    let plain = text(200);
    let c = seal_maybe_compressed(&d, ObjKind::Blob, "a", &plain, true);
    assert_eq!(c[0], OBJ_DEFLATE);
    assert!(c.len() < plain.len() / 2, "{} vs {}", c.len(), plain.len());
    assert_eq!(open(&d, ObjKind::Blob, "a", &c).unwrap(), plain);
    // 不压缩时仍是 v1，读法不变
    let v1 = seal(&d, ObjKind::Blob, "a", &plain);
    assert_eq!(v1[0], OBJ_PLAIN);
    assert_eq!(open(&d, ObjKind::Blob, "a", &v1).unwrap(), plain);
}

#[test]
fn incompressible_or_short_stays_v1() {
    let d = Dek::generate().files_key();
    let random: Vec<u8> = (0..64).flat_map(|_| random_bytes::<64>()).collect();
    let c = seal_maybe_compressed(&d, ObjKind::Blob, "a", &random, true);
    assert_eq!(c[0], OBJ_PLAIN);
    let short = b"a = 1\na = 1\na = 1\n";
    assert_eq!(
        seal_maybe_compressed(&d, ObjKind::Blob, "a", short, true)[0],
        OBJ_PLAIN
    );
}

#[test]
fn flipping_version_byte_fails_authentication() {
    let d = Dek::generate().files_key();
    let mut v2 = seal_maybe_compressed(&d, ObjKind::Blob, "a", &text(200), true);
    v2[0] = OBJ_PLAIN;
    assert_eq!(open(&d, ObjKind::Blob, "a", &v2), Err(CryptoError::Decrypt));
    let mut v1 = seal(&d, ObjKind::Blob, "a", &text(200));
    v1[0] = OBJ_DEFLATE;
    assert_eq!(open(&d, ObjKind::Blob, "a", &v1), Err(CryptoError::Decrypt));
}

#[test]
fn v2_still_binds_kind_and_id() {
    let d = Dek::generate().files_key();
    let c = seal_maybe_compressed(&d, ObjKind::Blob, "a", &text(200), true);
    assert!(open(&d, ObjKind::Blob, "b", &c).is_err());
    assert!(open(&d, ObjKind::Manifest, "a", &c).is_err());
}

#[test]
fn unknown_higher_version_is_too_new_not_corrupt() {
    let d = Dek::generate().files_key();
    let mut c = seal(&d, ObjKind::Blob, "a", b"x");
    c[0] = OBJ_DEFLATE + 1;
    assert_eq!(open(&d, ObjKind::Blob, "a", &c), Err(CryptoError::TooNew));
    c[0] = 0;
    assert_eq!(open(&d, ObjKind::Blob, "a", &c), Err(CryptoError::Decrypt));
    // 不像版本号的首字节（如存储返回了 HTML）是损坏，不是新版本
    let html = b"<html><body>error</body></html>".repeat(4);
    assert_eq!(
        open(&d, ObjKind::Blob, "a", &html),
        Err(CryptoError::Decrypt)
    );
}

#[test]
fn inflate_beyond_limit_is_rejected() {
    let d = Dek::generate().files_key();
    let c = seal_maybe_compressed(&d, ObjKind::Blob, "a", &vec![0u8; INFLATE_LIMIT + 1], true);
    assert_eq!(c[0], OBJ_DEFLATE);
    assert_eq!(open(&d, ObjKind::Blob, "a", &c), Err(CryptoError::Decrypt));
}

#[test]
fn meta_without_levels_is_level_one_and_serializes_like_old_versions() {
    let d = Dek::generate();
    let old = format!(r#"{{"format":2,"check":"{}"}}"#, Meta::new(&d).check);
    let m = Meta::from_json(old.as_bytes()).unwrap();
    assert_eq!((m.read_level, m.write_level), (1, 1));
    assert_eq!(m.access(), Access::ReadWrite);
    assert!(!m.allows_deflate());
    // 级别为 1 时不写出新字段：0.134/0.135 写的与新版写的同形
    let json = String::from_utf8(Meta::new(&d).to_json()).unwrap();
    assert!(!json.contains("level"), "{json}");
}

#[test]
fn meta_levels_roundtrip_keep_format_two_and_decide_access() {
    let d = Dek::generate();
    let mut m = Meta::new(&d);
    m.read_level = 2;
    m.write_level = 2;
    let back = Meta::from_json(&m.to_json()).unwrap();
    assert_eq!(back, m);
    assert_eq!(back.format, 2, "format 永远是 2，旧版才不会提示重置远端");
    assert!(back.allows_deflate());
    assert_eq!(back.access(), Access::ReadWrite);
    m.write_level = FORMAT_LEVEL + 1;
    assert_eq!(m.access(), Access::ReadOnly);
    m.read_level = FORMAT_LEVEL + 1;
    assert_eq!(m.access(), Access::None);
}

fn dek_of(bytes: [u8; 32]) -> Dek {
    Dek::from_base64(&B64.encode(bytes)).unwrap()
}

#[test]
fn user_key_accepts_random_and_keeps_tolerance() {
    let d = Dek::generate();
    let s = d.to_key_string();
    assert_eq!(Dek::from_user_key(&s).unwrap(), d);
    assert_eq!(
        Dek::from_user_key(&format!(" {} ", s.to_uppercase().replace('-', "－"))).unwrap(),
        d
    );
    // 长度错仍是格式错误，不是「太规律」
    assert!(matches!(
        Dek::from_user_key(&s[..51]),
        Err(CryptoError::Format(_))
    ));
}

#[test]
fn user_key_rejects_regular_patterns() {
    let cycle = |p: usize| -> [u8; 32] {
        let mut b = [0u8; 32];
        for (i, v) in b.iter_mut().enumerate() {
            *v = 0x37 + (i % p) as u8 * 29;
        }
        b
    };
    let mut up = [0u8; 32];
    let mut down = [0u8; 32];
    let mut few = [0u8; 32];
    for i in 0..32 {
        up[i] = 7 + i as u8;
        down[i] = 200 - i as u8;
        // 不同取值只有 15 种，且不呈短周期
        few[i] = ((i * 7 + i / 5) % 15) as u8 * 3;
    }
    let cases = [
        ("全零", [0u8; 32]),
        ("全同", [0xAB; 32]),
        ("周期2", cycle(2)),
        ("周期4", cycle(4)),
        ("递增", up),
        ("递减", down),
        ("取值少", few),
    ];
    for (name, b) in cases {
        let d = dek_of(b);
        assert!(
            matches!(
                Dek::from_user_key(&d.to_key_string()),
                Err(CryptoError::WeakKey(_))
            ),
            "{name} 应被拒"
        );
        // 已有入口不受限
        assert_eq!(
            Dek::from_key_string(&d.to_key_string()).unwrap(),
            d,
            "{name}"
        );
    }
    // 周期 5 且取值足够多不算弱
    let mut ok = [0u8; 32];
    for (i, v) in ok.iter_mut().enumerate() {
        *v = [11u8, 97, 3, 200, 54][i % 5].wrapping_add((i / 5) as u8 * 31);
    }
    assert!(Dek::from_user_key(&dek_of(ok).to_key_string()).is_ok());
}
