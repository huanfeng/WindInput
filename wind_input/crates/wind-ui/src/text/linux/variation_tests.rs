use super::*;

/// 拼一个 `fvar` 表：`axes` 为 (标签, 最小, 默认, 最大)，`instances` 为各命名实例的坐标。
/// 每个实例记录带 postScriptNameID（`instanceSize = 6 + 4 × 轴数`），验证按 instanceSize 跨步。
fn fvar(axes: &[(&[u8; 4], f32, f32, f32)], instances: &[&[f32]]) -> Vec<u8> {
    let fixed = |v: f32| ((v * 65536.0) as i32).to_be_bytes();
    let n = axes.len() as u16;
    let mut t = Vec::new();
    for v in [1u16, 0, 16, 2, n, 20, instances.len() as u16, 6 + 4 * n] {
        t.extend(v.to_be_bytes());
    }
    for (tag, min, def, max) in axes {
        t.extend(*tag);
        t.extend(fixed(*min));
        t.extend(fixed(*def));
        t.extend(fixed(*max));
        t.extend([0, 0, 1, 0]);
    }
    for coords in instances {
        t.extend([1, 2, 0, 0]);
        for &c in *coords {
            t.extend(fixed(c));
        }
        t.extend([0xFF, 0xFF]);
    }
    t
}

/// fontconfig 的 `FC_INDEX` 低 16 位是 face、高位是命名实例：未拆分就当 face 序号用，
/// 可变字体的实例会因序号越界加载失败。
#[test]
fn fc_index_splits_into_face_and_instance() {
    assert_eq!(split_fc_index(0x40002), (2, 4));
    assert_eq!(split_fc_index(262144), (0, 4));
    assert_eq!(split_fc_index(3), (3, 0));
    assert_eq!(split_fc_index(0), (0, 0));
    assert_eq!(split_fc_index(-1), (0, 0));
}

/// 实例号从 1 起数，取出该实例记录里各轴的坐标（与轴的顺序一一对应）。
#[test]
fn named_instance_coords_pick_the_right_record() {
    let wght = Tag::from_bytes(b"wght");
    let wdth = Tag::from_bytes(b"wdth");
    let t = fvar(
        &[
            (b"wght", 100.0, 100.0, 900.0),
            (b"wdth", 75.0, 100.0, 100.0),
        ],
        &[&[100.0, 100.0], &[400.0, 100.0], &[700.0, 75.0]],
    );
    assert_eq!(
        named_instance_coords(&t, 2),
        Some(vec![(wght, 400.0), (wdth, 100.0)])
    );
    assert_eq!(
        named_instance_coords(&t, 3),
        Some(vec![(wght, 700.0), (wdth, 75.0)])
    );
}

/// 实例 0（默认坐标）、越界实例、坏表都不给坐标，调用方据此保持默认坐标。
#[test]
fn named_instance_coords_reject_out_of_range() {
    let t = fvar(&[(b"wght", 100.0, 100.0, 900.0)], &[&[400.0]]);
    assert!(named_instance_coords(&t, 0).is_none());
    assert!(named_instance_coords(&t, 2).is_none());
    assert!(
        named_instance_coords(&t[..t.len() - 4], 1).is_none(),
        "截断"
    );
    let mut bad = t.clone();
    bad[1] = 2; // 版本号不是 1.x
    assert!(named_instance_coords(&bad, 1).is_none());
}
