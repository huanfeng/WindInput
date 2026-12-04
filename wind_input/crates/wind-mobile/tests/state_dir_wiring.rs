//! 移动端核心的引擎运行时状态落在本机目录：旧版留在用户目录里的派生目录被迁走，设备标识不变。
//!
//! 只放这一个测试：`MobileCore::new` 会写进程环境变量，同进程并行跑多个会互相干扰。

use std::path::{Path, PathBuf};
use std::sync::Arc;

use wind_mobile::{CandidateFrame, InputStatus, MobileCore, MobileEventSink};
use wind_store::state_relocate::DERIVED_DIR_ID;
use wind_store::store::{StateLoc, Store, derived_state_dir};

struct NullSink;

impl MobileEventSink for NullSink {
    fn on_candidates(&self, _: CandidateFrame) {}
    fn on_hide_candidates(&self) {}
    fn on_status(&self, _: InputStatus) {}
    fn on_toast(&self, _: String) {}
}

fn device_line(state_dir: &Path) -> Option<String> {
    std::fs::read_to_string(state_dir.join("device.toml"))
        .ok()?
        .lines()
        .find(|l| l.starts_with("device_id"))
        .map(str::to_string)
}

#[test]
fn mobile_core_keeps_runtime_state_in_local_root() {
    let data_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../build_dev/data");
    if !data_dir.join("config.toml").exists() {
        if std::env::var_os("CI").is_some() {
            eprintln!("跳过：缺少默认数据 {}（CI 环境）", data_dir.display());
            return;
        }
        panic!(
            "缺少默认数据 {}，本地不允许跳过（设 CI 环境变量可跳过）",
            data_dir.display()
        );
    }
    let root = std::env::temp_dir().join(format!("wind-mobile-state-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let (user_root, local_root) = (root.join("user"), root.join("local"));
    std::fs::create_dir_all(&user_root).unwrap();
    std::fs::write(
        user_root.join("meta.toml"),
        format!(
            "format_version = {}\ndir_id = \"d1\"\n",
            wind_store::migrate_p3::FULLY_MIGRATED_VERSION
        ),
    )
    .unwrap();
    // 旧版布局：运行时状态在用户目录 redb 旁
    let redb = user_root.join("userdata.redb");
    let old = derived_state_dir(&redb);
    drop(
        Store::open_with_state(
            &redb,
            StateLoc {
                state_dir: old.clone(),
                dir_id: DERIVED_DIR_ID.into(),
                text_dir: user_root.join(wind_store::DATA_DIR_NAME),
                legacy_done: true,
            },
        )
        .unwrap(),
    );
    let id = device_line(&old).expect("旧目录应有设备标识");

    let _core = MobileCore::new(
        &data_dir,
        &user_root,
        &local_root,
        "pinyin",
        Arc::new(NullSink),
    );

    assert!(!old.exists(), "用户目录里不应再有运行时状态");
    let new = local_root.join("state/runtime/d1");
    assert_eq!(
        device_line(&new).as_deref(),
        Some(id.as_str()),
        "设备标识不变"
    );
    assert!(new.join("lock").is_file());
    let _ = std::fs::remove_dir_all(&root);
}
