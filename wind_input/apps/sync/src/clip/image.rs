//! 剪贴板图片的纯格式处理：PNG 解码 / 编码、缩略图、Windows 设备无关位图（DIB）与 PNG 互转。
//! 全平台编译，便于在 Linux 上测试 Windows 的格式转换。

use std::io::Cursor;

use wind_lan::MAX_THUMB;

/// 解码时允许的最大像素数（约 8000×5000）：剪贴板里的位图不会更大，挡住畸形头部撑爆内存。
const MAX_PIXELS: u64 = 40_000_000;
/// 缩略图的最长边，放不进 [`MAX_THUMB`] 时逐级减半。
const THUMB_EDGE: u32 = 160;

/// RGBA8 位图。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rgba {
    pub w: u32,
    pub h: u32,
    pub px: Vec<u8>,
}

fn pixels_ok(w: u32, h: u32) -> bool {
    w > 0 && h > 0 && (w as u64) * (h as u64) <= MAX_PIXELS
}

/// 是不是 PNG（只看文件签名）。
pub fn is_png(b: &[u8]) -> bool {
    b.starts_with(b"\x89PNG\r\n\x1a\n")
}

/// 截到 IEND 块末尾：Windows 的全局内存块按粒度取整、X11 的属性可能补齐，尾部会多出垃圾字节。
/// 不是完整 PNG 时原样返回。
pub fn png_trim(b: &[u8]) -> &[u8] {
    let mut i = 8;
    while let Some(len) = b.get(i..i + 4) {
        let len = u32::from_be_bytes([len[0], len[1], len[2], len[3]]) as usize;
        let end = i.saturating_add(12).saturating_add(len);
        if end > b.len() {
            break;
        }
        if &b[i + 4..i + 8] == b"IEND" {
            return &b[..end];
        }
        i = end;
    }
    b
}

pub fn decode_png(b: &[u8]) -> Option<Rgba> {
    let mut d = png::Decoder::new(Cursor::new(b));
    d.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut r = d.read_info().ok()?;
    let (w, h) = (r.info().width, r.info().height);
    if !pixels_ok(w, h) {
        return None;
    }
    let mut buf = vec![0u8; r.output_buffer_size()?];
    let info = r.next_frame(&mut buf).ok()?;
    buf.truncate(info.buffer_size());
    let px = match info.color_type {
        png::ColorType::Rgba => buf,
        png::ColorType::Rgb => buf
            .as_chunks::<3>()
            .0
            .iter()
            .flat_map(|c| [c[0], c[1], c[2], 255])
            .collect(),
        png::ColorType::GrayscaleAlpha => buf
            .as_chunks::<2>()
            .0
            .iter()
            .flat_map(|c| [c[0], c[0], c[0], c[1]])
            .collect(),
        png::ColorType::Grayscale => buf.iter().flat_map(|&g| [g, g, g, 255]).collect(),
        png::ColorType::Indexed => return None,
    };
    (px.len() == (w as usize) * (h as usize) * 4).then_some(Rgba { w, h, px })
}

pub fn encode_png(img: &Rgba) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    {
        let mut e = png::Encoder::new(&mut out, img.w, img.h);
        e.set_color(png::ColorType::Rgba);
        e.set_depth(png::BitDepth::Eight);
        e.set_compression(png::Compression::Balanced);
        let mut w = e.write_header().ok()?;
        w.write_image_data(&img.px).ok()?;
    }
    Some(out)
}

/// 最近邻缩放到最长边不超过 `edge`（本来就小的不放大）。
fn shrink(img: &Rgba, edge: u32) -> Rgba {
    let long = img.w.max(img.h);
    if long <= edge {
        return img.clone();
    }
    let w = ((img.w as u64 * edge as u64 / long as u64) as u32).max(1);
    let h = ((img.h as u64 * edge as u64 / long as u64) as u32).max(1);
    let mut px = Vec::with_capacity((w * h * 4) as usize);
    for y in 0..h {
        let sy = (y as u64 * img.h as u64 / h as u64) as usize;
        for x in 0..w {
            let sx = (x as u64 * img.w as u64 / w as u64) as usize;
            let i = (sy * img.w as usize + sx) * 4;
            px.extend_from_slice(&img.px[i..i + 4]);
        }
    }
    Rgba { w, h, px }
}

/// 缩略图 PNG（≤ [`MAX_THUMB`]）；原图解不开时为空（接收方照样能点选拉取）。
pub fn thumbnail(png_bytes: &[u8]) -> Vec<u8> {
    let Some(img) = decode_png(png_bytes) else {
        return Vec::new();
    };
    let mut edge = THUMB_EDGE;
    while edge >= 8 {
        if let Some(t) = encode_png(&shrink(&img, edge))
            && t.len() <= MAX_THUMB
        {
            return t;
        }
        edge /= 2;
    }
    Vec::new()
}

// ── Windows DIB ────────────────────────────────────────────

const BI_RGB: u32 = 0;
const BI_BITFIELDS: u32 = 3;

fn u16_at(b: &[u8], i: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(i..i + 2)?.try_into().ok()?))
}
fn u32_at(b: &[u8], i: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(i..i + 4)?.try_into().ok()?))
}
fn i32_at(b: &[u8], i: usize) -> Option<i32> {
    Some(i32::from_le_bytes(b.get(i..i + 4)?.try_into().ok()?))
}

/// `CF_DIB` / `CF_DIBV5` 的内容（`BITMAPINFOHEADER` 或 `BITMAPV5HEADER` 起头）→ RGBA。
/// 只认 24 / 32 位、未压缩或 BI_BITFIELDS（标准 BGRA 掩码）；其余返回 None。
/// 32 位且 alpha 全为 0 时按不透明处理（多数程序放的 32 位 DIB 不写 alpha）。
pub fn dib_to_rgba(b: &[u8]) -> Option<Rgba> {
    let hsize = u32_at(b, 0)? as usize;
    if hsize < 40 || hsize > b.len() {
        return None;
    }
    let w = i32_at(b, 4)?;
    let h = i32_at(b, 8)?;
    let bpp = u16_at(b, 14)?;
    let comp = u32_at(b, 16)?;
    let clr_used = u32_at(b, 32)? as usize;
    if w <= 0 || h == 0 || !(bpp == 24 || bpp == 32) {
        return None;
    }
    let (w, top_down, h) = (w as u32, h < 0, h.unsigned_abs());
    if !pixels_ok(w, h) {
        return None;
    }
    let mut off = hsize;
    match comp {
        BI_RGB => {}
        BI_BITFIELDS if bpp == 32 => {
            // 掩码在 V4/V5 头里；仅 40 字节头时跟在头后 12 字节
            let masks = if hsize >= 52 { 40 } else { hsize };
            let (r, g, bl) = (
                u32_at(b, masks)?,
                u32_at(b, masks + 4)?,
                u32_at(b, masks + 8)?,
            );
            if (r, g, bl) != (0x00ff_0000, 0x0000_ff00, 0x0000_00ff) {
                return None;
            }
            if hsize == 40 {
                off += 12;
            }
        }
        _ => return None,
    }
    off += clr_used * 4;
    let stride = ((w as usize * bpp as usize).div_ceil(32)) * 4;
    let data = b.get(off..off + stride * h as usize)?;
    let step = bpp as usize / 8;
    let mut px = Vec::with_capacity(w as usize * h as usize * 4);
    let mut any_alpha = false;
    for y in 0..h as usize {
        let row = if top_down { y } else { h as usize - 1 - y };
        let line = &data[row * stride..row * stride + w as usize * step];
        for c in line.chunks_exact(step) {
            let a = if step == 4 { c[3] } else { 255 };
            any_alpha |= step == 4 && a != 0;
            px.extend_from_slice(&[c[2], c[1], c[0], a]);
        }
    }
    if bpp == 32 && !any_alpha {
        px.as_chunks_mut::<4>()
            .0
            .iter_mut()
            .for_each(|p| p[3] = 255);
    }
    Some(Rgba { w, h, px })
}

/// RGBA → `CF_DIB`（40 字节 `BITMAPINFOHEADER`、32 位、自下而上、BI_RGB）。
pub fn rgba_to_dib(img: &Rgba) -> Vec<u8> {
    let (w, h) = (img.w as usize, img.h as usize);
    let mut out = Vec::with_capacity(40 + w * h * 4);
    out.extend_from_slice(&40u32.to_le_bytes());
    out.extend_from_slice(&(img.w as i32).to_le_bytes());
    out.extend_from_slice(&(img.h as i32).to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&32u16.to_le_bytes());
    out.extend_from_slice(&BI_RGB.to_le_bytes());
    out.extend_from_slice(&((w * h * 4) as u32).to_le_bytes());
    out.extend_from_slice(&[0u8; 16]); // 分辨率、调色板
    for y in (0..h).rev() {
        for p in img.px[y * w * 4..(y + 1) * w * 4].as_chunks::<4>().0 {
            out.extend_from_slice(&[p[2], p[1], p[0], p[3]]);
        }
    }
    out
}

#[cfg(test)]
#[path = "image_tests.rs"]
mod tests;
