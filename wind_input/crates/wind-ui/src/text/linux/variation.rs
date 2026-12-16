//! 可变字体的命名实例：fontconfig 把可变字体的每个命名实例（Regular、Bold……）当成一个独立
//! face 报出来，`FC_INDEX` 的高位就是实例号。这里把实例号还原成 `fvar` 里的轴坐标并应用到
//! ttf-parser 的 face 上，此后度量、轮廓、整形（rustybuzz 从同一个 face 克隆）都按该实例走。

use ttf_parser::{Face, Tag};

/// fontconfig `FC_INDEX` → (集合内序号, 命名实例号)。按 FreeType 的约定编码：低 16 位是
/// face 序号，其上是命名实例号（从 1 起，0 = 默认坐标）。负值（不该出现）按 0 处理。
pub(crate) fn split_fc_index(raw: i32) -> (u32, u16) {
    let raw = raw.max(0) as u32;
    (raw & 0xFFFF, (raw >> 16) as u16)
}

/// `fvar` 表里第 `instance` 个命名实例（从 1 起）的各轴坐标（用户空间值）。
/// `instance == 0`、表损坏或越界时为 `None`。
pub(crate) fn named_instance_coords(fvar: &[u8], instance: u16) -> Option<Vec<(Tag, f32)>> {
    let n = usize::from(instance.checked_sub(1)?);
    let u16_at = |o: usize| Some(u16::from_be_bytes(fvar.get(o..o + 2)?.try_into().ok()?));
    let fixed_at = |o: usize| {
        Some(i32::from_be_bytes(fvar.get(o..o + 4)?.try_into().ok()?) as f32 / 65536.0)
    };
    if u16_at(0)? != 1 {
        return None;
    }
    let axes_off = usize::from(u16_at(4)?);
    let axis_count = usize::from(u16_at(8)?);
    let axis_size = usize::from(u16_at(10)?);
    let instance_count = usize::from(u16_at(12)?);
    let instance_size = usize::from(u16_at(14)?);
    if axis_count == 0 || axis_size < 20 || instance_size < 4 + 4 * axis_count {
        return None;
    }
    if n >= instance_count {
        return None;
    }
    let rec = axes_off + axis_count * axis_size + n * instance_size;
    (0..axis_count)
        .map(|i| {
            let a = axes_off + i * axis_size;
            let tag = Tag(u32::from_be_bytes(fvar.get(a..a + 4)?.try_into().ok()?));
            Some((tag, fixed_at(rec + 4 + 4 * i)?))
        })
        .collect()
}

/// 已应用的命名实例。
pub(crate) struct Applied {
    /// 该实例的 `wght` 轴值（字体没有这根轴时为 `None`）。
    pub wght: Option<f32>,
}

/// 把第 `instance` 个命名实例的坐标应用到 `face`。实例不存在时返回 `None`，`face` 保持默认坐标。
///
/// 只对偏离默认值的轴调 `set_variation`：ttf-parser 每次调用都会把全部坐标再过一遍
/// `avar`，多根轴同时偏离默认值且字体带 `avar` 时先设的轴会被重复映射（CJK 可变字体只有
/// `wght` 一根轴，不受影响）。
pub(crate) fn apply_named_instance(face: &mut Face<'_>, instance: u16) -> Option<Applied> {
    let fvar = face.raw_face().table(Tag::from_bytes(b"fvar"))?;
    let coords = named_instance_coords(fvar, instance)?;
    let defaults: Vec<(Tag, f32)> = face
        .variation_axes()
        .into_iter()
        .map(|a| (a.tag, a.def_value))
        .collect();
    let mut wght = None;
    for (tag, v) in coords {
        if tag == Tag::from_bytes(b"wght") {
            wght = Some(v);
        }
        if defaults.iter().any(|&(t, d)| t == tag && d != v) {
            face.set_variation(tag, v);
        }
    }
    Some(Applied { wght })
}

#[cfg(test)]
#[path = "variation_tests.rs"]
mod tests;
