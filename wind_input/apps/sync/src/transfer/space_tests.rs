use super::*;

#[test]
fn enough_needs_margin() {
    assert!(enough(100 + SPACE_MARGIN, 100));
    assert!(!enough(99 + SPACE_MARGIN, 100));
    assert!(!enough(0, 0));
    // 不溢出
    assert!(!enough(u64::MAX - 1, u64::MAX));
}

#[test]
fn free_bytes_of_temp_dir() {
    let d = tempfile::tempdir().unwrap();
    assert!(free_bytes(d.path()).unwrap() > 0);
    assert!(free_bytes(&d.path().join("没有这个目录")).is_err());
}
