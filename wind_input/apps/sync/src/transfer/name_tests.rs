use super::*;

#[test]
fn sanitize_malicious_names() {
    let cases: &[(&str, &str)] = &[
        (r"..\..\x", "x"),
        ("../../etc/passwd", "passwd"),
        (r"C:\x", "x"),
        ("C:x", "C_x"),
        ("a.txt.", "a.txt"),
        ("a.txt . . ", "a.txt"),
        ("evil\u{202e}gnp.exe", "evilgnp.exe"),
        ("a\u{2066}b\u{200f}c", "abc"),
        ("a\nb\tc\u{0}d\u{7f}", "abcd"),
        ("...", "未命名"),
        ("..", "未命名"),
        ("", "未命名"),
        ("/", "未命名"),
        (r"dir\", "dir"),
        ("   ", "未命名"),
        (".bashrc", "bashrc"),
        ("a<b>c|d?e*f\"g", "a_b_c_d_e_f_g"),
        ("照片 1.jpg", "照片 1.jpg"),
        ("a.txt:evil", "a.txt_evil"),
    ];
    for (raw, want) in cases {
        assert_eq!(sanitize(raw), *want, "raw={raw:?}");
    }
}

#[test]
fn sanitize_reserved_names_get_prefix() {
    for raw in [
        "CON",
        "con.txt",
        "CON.txt",
        "PRN.tar.gz",
        "aux",
        "NUL.png",
        "COM1",
        "com9.log",
        "LPT1.txt",
        "lpt9",
        "COM\u{b9}.txt",
        "CON .txt",
    ] {
        let s = sanitize(raw);
        assert!(s.starts_with('_'), "raw={raw:?} got={s:?}");
        assert!(!is_reserved(&s), "raw={raw:?} got={s:?}");
    }
    // 不是保留名的近似名原样保留
    for raw in ["CONSOLE.txt", "COM10", "LPT0.txt", "nul1"] {
        assert_eq!(sanitize(raw), raw);
    }
}

#[test]
fn sanitize_truncates_keeping_extension() {
    let raw = format!("{}.png", "a".repeat(300));
    let s = sanitize(&raw);
    assert_eq!(s.chars().count(), MAX_NAME_CHARS);
    assert!(s.ends_with(".png"), "{s}");
    // 中文长名：字节数也受限，留出序号与 .part 的余量
    let raw = format!("{}.jpg", "图".repeat(300));
    let s = sanitize(&raw);
    assert!(s.len() <= MAX_NAME_BYTES, "{}", s.len());
    assert!(s.ends_with(".jpg"));
    // 截断后结尾是空格或点也要去掉
    let raw = format!("{} b.png", "a".repeat(115));
    let s = sanitize(&raw);
    assert!(!s.trim_end_matches(".png").ends_with(' '), "{s:?}");
}

#[test]
fn sanitize_is_idempotent_and_safe() {
    for raw in [
        r"..\..\x",
        "CON.txt",
        "a.txt.",
        "...",
        &"字".repeat(500),
        "\u{202e}\u{202e}",
        "x/../../y.png",
    ] {
        let s = sanitize(raw);
        assert!(!s.is_empty());
        assert!(!s.contains('/') && !s.contains('\\'), "{s:?}");
        assert!(s != "." && s != "..");
        assert!(!is_reserved(&s));
        assert_eq!(sanitize(&s), s, "raw={raw:?}");
    }
}

#[test]
fn ext_for_mime_table() {
    let cases = [
        ("image/png", Some("png")),
        ("image/jpeg", Some("jpg")),
        ("image/webp", Some("webp")),
        ("image/gif", Some("gif")),
        ("image/bmp", Some("bmp")),
        ("image/heic", Some("heic")),
        ("text/plain", Some("txt")),
        ("Text/Plain; charset=utf-8", Some("txt")),
        ("application/x-unknown", None),
        ("", None),
    ];
    for (mime, want) in cases {
        assert_eq!(ext_for_mime(mime), want, "{mime}");
    }
}

#[test]
fn with_ext_keeps_or_appends() {
    assert_eq!(with_ext("a.jpg", "image/png"), "a.jpg");
    assert_eq!(with_ext("photo", "image/png"), "photo.png");
    assert_eq!(with_ext("note", "text/plain"), "note.txt");
    assert_eq!(with_ext("blob", "application/x-unknown"), "blob");
    // 不像扩展名的后缀照样补
    assert_eq!(with_ext("v1.2 final", "image/jpeg"), "v1.2 final.jpg");
    // 结果仍经清洗
    assert_eq!(with_ext("CON", "image/png"), "_CON.png");
    assert_eq!(with_ext(r"..\x", "image/png"), "x.png");
}

fn tmp_dir(tag: &str) -> tempfile::TempDir {
    tempfile::Builder::new().prefix(tag).tempdir().unwrap()
}

#[test]
fn unique_path_numbers_and_stays_in_dir() {
    let d = tmp_dir("uniq");
    let dir = d.path();
    let mut got = Vec::new();
    for _ in 0..3 {
        let p = unique_path(dir, "a.txt").unwrap();
        assert_eq!(p.parent(), Some(dir));
        std::fs::write(&p, b"x").unwrap();
        got.push(p.file_name().unwrap().to_string_lossy().into_owned());
    }
    assert_eq!(got, ["a.txt", "a (2).txt", "a (3).txt"]);
    // 无扩展名
    std::fs::write(dir.join("b"), b"x").unwrap();
    assert_eq!(unique_path(dir, "b").unwrap(), dir.join("b (2)"));
}

#[test]
fn unique_path_skips_pending_part() {
    let d = tmp_dir("uniq-part");
    let dir = d.path();
    std::fs::write(dir.join("a.png.qfpart"), b"x").unwrap();
    assert_eq!(unique_path(dir, "a.png").unwrap(), dir.join("a (2).png"));
    // 浏览器等别家的 .part 不算本功能在收
    std::fs::write(dir.join("b.png.part"), b"x").unwrap();
    assert_eq!(unique_path(dir, "b.png").unwrap(), dir.join("b.png"));
    assert_eq!(PART_SUFFIX, ".qfpart");
}

#[test]
fn default_name_uses_given_offset() {
    // 2026-12-05 23:30:00 UTC
    let t = 1_796_513_400;
    assert_eq!(
        default_name("图片", t, 0, "jpg"),
        "图片-20261205-233000.jpg"
    );
    // 东八区跨到次日
    assert_eq!(
        default_name("图片", t, 8 * 3600, "jpg"),
        "图片-20261206-073000.jpg"
    );
    // 西五区
    assert_eq!(
        default_name("文本", t, -5 * 3600, "txt"),
        "文本-20261205-183000.txt"
    );
    // 负偏移跨到前一日：2026-12-06 02:00 UTC，西五区为 12-05 21:00
    assert_eq!(
        default_name("文本", 1_796_522_400, -5 * 3600, "txt"),
        "文本-20261205-210000.txt"
    );
    // 半小时偏移
    assert_eq!(
        default_name("图片", t, 5 * 3600 + 1800, "png"),
        "图片-20261206-050000.png"
    );
}

#[test]
fn local_offset_is_sane() {
    let off = local_offset_secs(1_796_513_400);
    assert!(off.abs() <= 14 * 3600, "{off}");
}

#[test]
fn unique_path_rejects_escaping_names() {
    let d = tmp_dir("uniq-bad");
    let dir = d.path();
    for name in ["../x", "a/b", "..", ".", ""] {
        assert!(unique_path(dir, name).is_err(), "{name:?}");
    }
    #[cfg(windows)]
    assert!(unique_path(dir, r"..\x").is_err());
}

#[test]
fn sniff_image_mime_magic() {
    let cases: &[(&[u8], Option<&str>)] = &[
        (b"\x89PNG\r\n\x1a\n\0\0", Some("image/png")),
        (b"\xff\xd8\xff\xe0\0\x10JFIF", Some("image/jpeg")),
        (b"GIF89a\x01\0", Some("image/gif")),
        (b"GIF87a\x01\0", Some("image/gif")),
        (b"RIFF\x24\0\0\0WEBPVP8 ", Some("image/webp")),
        (b"BM\x36\0\0\0\0\0\0\0\x36\0\0\0", Some("image/bmp")),
        (b"RIFF\x24\0\0\0WAVEfmt ", None),
        (b"hello world", None),
        (b"\x89PN", None),
        (b"", None),
    ];
    for (bytes, want) in cases {
        assert_eq!(sniff_image_mime(bytes), *want, "{bytes:?}");
    }
}

#[test]
fn sanitize_reserved_prefix_respects_limit() {
    let raw = format!("CON.{}", "a".repeat(200));
    let s = sanitize(&raw);
    assert!(s.chars().count() <= MAX_NAME_CHARS, "{}", s.chars().count());
    assert!(!is_reserved(&s), "{s}");
    assert_eq!(sanitize(&s), s);
}

#[test]
fn with_ext_sanitizes_first() {
    assert_eq!(with_ext("a.txt.", "image/png"), "a.txt");
    assert_eq!(with_ext("photo. ", "image/png"), "photo.png");
    let long = with_ext(&"a".repeat(300), "image/png");
    assert!(long.chars().count() <= MAX_NAME_CHARS && long.ends_with(".png"));
}

#[test]
fn unique_path_requires_sanitized_name() {
    let d = tmp_dir("uniq-unsan");
    for name in ["a:b", "CON.txt", "a.txt.", ".hidden", "a\u{202e}b"] {
        let e = unique_path(d.path(), name).unwrap_err();
        assert_eq!(e.kind(), std::io::ErrorKind::InvalidInput, "{name:?}");
    }
}

#[test]
fn risky_extensions() {
    let risky = "exe com scr msi msp bat cmd ps1 psm1 vbs vbe js jse wsf wsh hta lnk url jar reg dll \
        cpl appimage sh apk dmg pkg pif msix msixbundle appx appxbundle appinstaller application \
        msc scf inf ps1xml psd1 vb wsc chm desktop command deb rpm run iso img vhd vhdx";
    for ext in risky.split_whitespace() {
        assert!(is_risky_ext(&format!("a.{ext}")), "{ext}");
        assert!(
            is_risky_ext(&format!("x.tar.{}", ext.to_uppercase())),
            "{ext}"
        );
    }
    for n in ["A.EXE", "setup.Msi", "app.AppImage", "a.MsixBundle"] {
        assert!(is_risky_ext(n), "{n}");
    }
    for n in [
        "a.txt",
        "a.exe.txt",
        "exe",
        "a.tar.gz",
        "a.json",
        "a.shx",
        "未命名",
        "a.jpg",
        "a.vbx",
        "a.image",
        "a.debx",
        "a.runner",
    ] {
        assert!(!is_risky_ext(n), "{n}");
    }
}
