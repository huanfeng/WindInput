use super::*;
use crate::store::{StateLoc, Store, derived_state_dir};
use std::path::{Path, PathBuf};

fn tmp(name: &str) -> PathBuf {
    let p = std::env::temp_dir().join(format!("wind_relocate_{name}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&p);
    std::fs::create_dir_all(&p).unwrap();
    p
}

fn open(user: &Path, state_dir: PathBuf, dir_id: &str) -> Store {
    Store::open_with_state(
        user.join("userdata.redb"),
        StateLoc {
            state_dir,
            dir_id: dir_id.into(),
            text_dir: user.join(crate::DATA_DIR_NAME),
            legacy_done: true,
        },
    )
    .unwrap()
}

fn device_id(state_dir: &Path) -> [u8; 16] {
    wind_userdata::device::load_existing(state_dir).expect("应有设备标识")
}

/// 用户目录里按旧版移动端的派生布局建一份状态，返回 (用户目录, 旧状态目录, 设备 id)。
fn legacy(root: &Path) -> (PathBuf, PathBuf, [u8; 16]) {
    let user = root.join("user");
    let old = derived_state_dir(&user.join("userdata.redb"));
    drop(open(&user, old.clone(), DERIVED_DIR_ID));
    std::fs::create_dir_all(old.join("pinyin")).unwrap();
    std::fs::write(old.join("pinyin/freq.meta"), "x").unwrap();
    let id = device_id(&old);
    (user, old, id)
}

#[test]
fn moves_whole_dir_and_keeps_device() {
    let root = tmp("move");
    let (user, old, id) = legacy(&root);
    let new = root.join("local/state/runtime/d1");
    assert!(relocate_derived_state(&old, &new, "d1"));
    assert!(!old.exists(), "旧目录应删除");
    assert!(!root.join("local/state/runtime/d1.migrating").exists());
    assert_eq!(
        std::fs::read_to_string(new.join("pinyin/freq.meta")).unwrap(),
        "x"
    );
    drop(open(&user, new.clone(), "d1"));
    assert_eq!(device_id(&new), id, "设备标识不变");
    let text = std::fs::read_to_string(new.join("device.toml")).unwrap();
    assert!(text.contains("\"d1\""), "{text}");
    let jnl = new
        .join("journal")
        .join(format!("{}.wjl", wind_userdata::device::hex(&id)));
    assert!(jnl.is_file() && !jnl.with_extension("wjl.sealed").exists());
}

#[test]
fn existing_target_is_not_overwritten() {
    let root = tmp("occupied");
    let (_, old, _) = legacy(&root);
    let new = root.join("local/state/runtime/d1");
    std::fs::create_dir_all(&new).unwrap();
    std::fs::write(new.join("device.toml"), "keep").unwrap();
    assert!(relocate_derived_state(&old, &new, "d1"));
    assert_eq!(
        std::fs::read_to_string(new.join("device.toml")).unwrap(),
        "keep"
    );
    assert!(old.join("device.toml").is_file(), "旧目录保留");
}

#[test]
fn empty_target_dir_is_replaced() {
    let root = tmp("empty");
    let (_, old, id) = legacy(&root);
    let new = root.join("local/state/runtime/d1");
    std::fs::create_dir_all(&new).unwrap();
    assert!(relocate_derived_state(&old, &new, "d1"));
    assert_eq!(device_id(&new), id);
}

#[test]
fn copy_failure_keeps_old_and_falls_back() {
    let root = tmp("fail");
    let (user, old, id) = legacy(&root);
    // 目标的上级是个普通文件：建不了暂存目录，与运行身份（root 也一样）无关
    std::fs::create_dir_all(root.join("local")).unwrap();
    std::fs::write(root.join("local/state"), "not a dir").unwrap();
    let new = root.join("local/state/runtime/d1");
    assert!(
        !relocate_derived_state(&old, &new, "d1"),
        "失败应回退旧位置"
    );
    assert!(!new.exists() && !root.join("local/state/runtime/d1.migrating").exists());
    assert_eq!(device_id(&old), id);
    // 回退按派生布局打开：设备标识照旧
    drop(open(&user, old.clone(), DERIVED_DIR_ID));
    assert_eq!(device_id(&old), id);
}

/// 上次复制到一半被杀：留下半截暂存，下次整个丢掉重来。
#[test]
fn stale_staging_is_discarded() {
    let root = tmp("stale");
    let (_, old, id) = legacy(&root);
    let new = root.join("local/state/runtime/d1");
    let staging = root.join("local/state/runtime/d1.migrating");
    std::fs::create_dir_all(staging.join("journal")).unwrap();
    std::fs::write(staging.join("device.toml"), "garbage").unwrap();
    std::fs::write(staging.join("journal/half.wjl"), "WJ").unwrap();
    assert!(relocate_derived_state(&old, &new, "d1"));
    assert!(!staging.exists() && !old.exists());
    assert_eq!(device_id(&new), id);
    assert!(!new.join("journal/half.wjl").exists());
}

/// 改名到位后、删旧目录前被杀：新旧同时在且设备 id 相同，下次启动用新的并清掉旧的。
#[test]
fn leftover_after_rename_is_cleaned() {
    let root = tmp("leftover");
    let (_, old, id) = legacy(&root);
    let new = root.join("local/state/runtime/d1");
    assert!(relocate_derived_state(&old, &new, "d1"));
    copy_dir(&new, &old).unwrap();
    assert!(relocate_derived_state(&old, &new, "d1"));
    assert!(!old.exists(), "同一设备的残留应清掉");
    assert_eq!(device_id(&new), id);
}

/// 旧目录只剩锁文件（别的实例迁完后被重建出的空壳）：清掉。
#[test]
fn lock_only_leftover_is_cleaned() {
    let root = tmp("lockonly");
    let (_, old, _) = legacy(&root);
    let new = root.join("local/state/runtime/d1");
    assert!(relocate_derived_state(&old, &new, "d1"));
    std::fs::create_dir_all(&old).unwrap();
    std::fs::write(old.join("lock"), "").unwrap();
    assert!(relocate_derived_state(&old, &new, "d1"));
    assert!(!old.exists());
}

const NO_WAIT: std::time::Duration = std::time::Duration::ZERO;

#[test]
fn busy_old_dir_is_left_alone() {
    let root = tmp("busy");
    let (user, old, id) = legacy(&root);
    let _holder = open(&user, old.clone(), DERIVED_DIR_ID);
    let new = root.join("local/state/runtime/d1");
    assert!(!relocate_with(&old, &new, "d1", NO_WAIT, &sync_dir));
    assert!(!new.exists());
    // 回退后按旧目录打开的实例拿不到锁：只读，不新建设备标识
    let second = open(&user, old.clone(), DERIVED_DIR_ID);
    assert_eq!(device_id(&old), id);
    drop(second);
    assert_eq!(device_id(&old), id);
}

/// 另一个实例迁移中（持着旧目录的锁）：等它放锁后接着处理，不回退旧目录。
#[test]
fn waits_for_busy_old_dir() {
    let root = tmp("wait");
    let (_, old, id) = legacy(&root);
    let lock = wind_userdata::device::try_lock(&old).unwrap().unwrap();
    let t = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(100));
        drop(lock);
    });
    let new = root.join("local/state/runtime/d1");
    assert!(relocate_with(
        &old,
        &new,
        "d1",
        std::time::Duration::from_secs(5),
        &sync_dir
    ));
    t.join().unwrap();
    assert!(!old.exists());
    assert_eq!(device_id(&new), id);
}

/// 改名成功后上级目录落盘失败：仍以新位置为准，旧目录暂留，下次启动清掉。
#[test]
fn parent_sync_failure_after_rename_still_uses_new() {
    let root = tmp("syncfail");
    let (_, old, id) = legacy(&root);
    let new = root.join("local/state/runtime/d1");
    let fail = |_: &Path| Err(std::io::Error::other("注入的落盘失败"));
    assert!(relocate_with(&old, &new, "d1", NO_WAIT, &fail));
    assert_eq!(device_id(&new), id);
    assert!(
        old.join("device.toml").is_file(),
        "落盘没成功前旧目录要留着"
    );
    assert!(relocate_derived_state(&old, &new, "d1"));
    assert!(!old.exists());
    assert_eq!(device_id(&new), id);
}

/// 新旧各有一份合法但不同的设备标识：不是本程序迁过的残留，旧目录保留，用新位置。
#[test]
fn different_device_in_target_keeps_old() {
    let root = tmp("otherdev");
    let (user, old, id) = legacy(&root);
    let new = root.join("local/state/runtime/d1");
    drop(open(&user, new.clone(), "d1"));
    let other = device_id(&new);
    assert_ne!(other, id);
    assert!(relocate_derived_state(&old, &new, "d1"));
    assert_eq!(device_id(&old), id);
    assert_eq!(device_id(&new), other);
}

#[test]
fn fresh_install_uses_new_location() {
    let root = tmp("fresh");
    let user = root.join("user");
    let old = derived_state_dir(&user.join("userdata.redb"));
    let new = root.join("local/state/runtime/d1");
    assert!(relocate_derived_state(&old, &new, "d1"));
    assert!(!old.exists());
}
