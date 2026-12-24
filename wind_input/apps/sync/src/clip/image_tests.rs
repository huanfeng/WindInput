use super::*;

fn gradient(w: u32, h: u32) -> Rgba {
    let mut px = Vec::new();
    for y in 0..h {
        for x in 0..w {
            px.extend_from_slice(&[(x * 7) as u8, (y * 13) as u8, ((x ^ y) * 3) as u8, 200]);
        }
    }
    Rgba { w, h, px }
}

/// 不可压缩的噪声图：逼缩略图逐级减半。
fn noise(w: u32, h: u32) -> Rgba {
    let mut s = 0x1234_5678u32;
    let px = (0..w * h * 4)
        .map(|_| {
            s ^= s << 13;
            s ^= s >> 17;
            s ^= s << 5;
            s as u8
        })
        .collect();
    Rgba { w, h, px }
}

#[test]
fn png_roundtrip() {
    let img = gradient(37, 21);
    let b = encode_png(&img).unwrap();
    assert!(is_png(&b));
    assert_eq!(decode_png(&b), Some(img));
    assert_eq!(decode_png(b"not a png"), None);
}

#[test]
fn thumbnail_fits_limit_and_keeps_aspect() {
    let big = encode_png(&noise(1200, 600)).unwrap();
    assert!(big.len() > MAX_THUMB);
    let t = thumbnail(&big);
    assert!(!t.is_empty() && t.len() <= MAX_THUMB, "{}", t.len());
    let d = decode_png(&t).unwrap();
    assert!(d.w <= 160 && d.w == d.h * 2, "{}x{}", d.w, d.h);
    // 小图不放大
    let small = encode_png(&gradient(10, 4)).unwrap();
    let ts = decode_png(&thumbnail(&small)).unwrap();
    assert_eq!((ts.w, ts.h), (10, 4));
    // 解不开的给空缩略图
    assert!(thumbnail(b"garbage").is_empty());
}

#[test]
fn dib_roundtrip_32bpp_bottom_up() {
    let img = gradient(5, 3);
    let dib = rgba_to_dib(&img);
    assert_eq!(dib.len(), 40 + 5 * 3 * 4);
    assert_eq!(dib_to_rgba(&dib), Some(img));
}

#[test]
fn dib_24bpp_with_padding_and_top_down() {
    // 3×2、24 位：每行 9 字节补到 12；高度为负 = 自上而下
    let mut b = Vec::new();
    b.extend_from_slice(&40u32.to_le_bytes());
    b.extend_from_slice(&3i32.to_le_bytes());
    b.extend_from_slice(&(-2i32).to_le_bytes());
    b.extend_from_slice(&1u16.to_le_bytes());
    b.extend_from_slice(&24u16.to_le_bytes());
    b.extend_from_slice(&[0u8; 24]);
    // 第一行：红、绿、蓝（BGR 存放）
    b.extend_from_slice(&[0, 0, 255, 0, 255, 0, 255, 0, 0, 0, 0, 0]);
    b.extend_from_slice(&[9, 9, 9, 9, 9, 9, 9, 9, 9, 0, 0, 0]);
    let img = dib_to_rgba(&b).unwrap();
    assert_eq!((img.w, img.h), (3, 2));
    assert_eq!(
        &img.px[..12],
        &[255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255]
    );
    assert_eq!(&img.px[12..16], &[9, 9, 9, 255]);
}

#[test]
fn dib_32bpp_zero_alpha_is_opaque() {
    let mut img = gradient(2, 2);
    img.px
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .for_each(|p| p[3] = 0);
    let back = dib_to_rgba(&rgba_to_dib(&img)).unwrap();
    assert!(back.px.as_chunks::<4>().0.iter().all(|p| p[3] == 255));
}

#[test]
fn dib_bitfields_v5_header() {
    // BITMAPV5HEADER（124 字节）、BI_BITFIELDS、标准 BGRA 掩码、1×1
    let mut b = vec![0u8; 124];
    b[0..4].copy_from_slice(&124u32.to_le_bytes());
    b[4..8].copy_from_slice(&1i32.to_le_bytes());
    b[8..12].copy_from_slice(&1i32.to_le_bytes());
    b[12..14].copy_from_slice(&1u16.to_le_bytes());
    b[14..16].copy_from_slice(&32u16.to_le_bytes());
    b[16..20].copy_from_slice(&3u32.to_le_bytes());
    b[40..44].copy_from_slice(&0x00ff_0000u32.to_le_bytes());
    b[44..48].copy_from_slice(&0x0000_ff00u32.to_le_bytes());
    b[48..52].copy_from_slice(&0x0000_00ffu32.to_le_bytes());
    b.extend_from_slice(&[1, 2, 3, 128]);
    assert_eq!(dib_to_rgba(&b).unwrap().px, [3, 2, 1, 128]);
    // 别的掩码不认
    b[40..44].copy_from_slice(&0x0000_00ffu32.to_le_bytes());
    assert_eq!(dib_to_rgba(&b), None);
}

#[test]
fn malformed_dib_is_rejected() {
    assert_eq!(dib_to_rgba(&[]), None);
    let mut b = rgba_to_dib(&gradient(4, 4));
    b.truncate(60); // 像素不够
    assert_eq!(dib_to_rgba(&b), None);
    let mut huge = rgba_to_dib(&gradient(1, 1));
    huge[4..8].copy_from_slice(&100_000i32.to_le_bytes());
    huge[8..12].copy_from_slice(&100_000i32.to_le_bytes());
    assert_eq!(dib_to_rgba(&huge), None);
}

#[test]
fn png_trim_drops_trailing_padding() {
    let b = encode_png(&gradient(3, 3)).unwrap();
    let mut padded = b.clone();
    padded.extend_from_slice(&[0u8; 13]);
    assert_eq!(png_trim(&padded), &b[..]);
    assert_eq!(png_trim(&b), &b[..]);
    // 截断的原样返回
    assert_eq!(png_trim(&b[..20]), &b[..20]);
}
