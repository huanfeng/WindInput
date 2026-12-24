use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use wind_config::Config;
use wind_coordinator::Coordinator;

use super::*;

fn data_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../build_dev/data")
}

/// 同 schema_settings 的测试核心：无头协调器 + 独立覆盖目录。缺数据：CI 跳过，本地失败。
fn core_at(root: &Path) -> Option<Arc<MobileCore>> {
    if !data_dir().join("schemas/wubi86.schema.toml").exists() {
        if std::env::var_os("CI").is_some() {
            return None;
        }
        panic!("缺少默认数据 {}，本地不允许跳过", data_dir().display());
    }
    let store = Arc::new(wind_store::Store::open(root.join("s.redb")).unwrap());
    let mut cfg = Config::default();
    cfg.schema.available = ["wubi86", "pinyin"].map(String::from).to_vec();
    cfg.schema.active = "wubi86".into();
    let coord = Coordinator::new_headless_with_store_override(
        cfg,
        Some(&data_dir()),
        store,
        Some(root.join("overrides")),
    );
    let core = Arc::new(MobileCore {
        coord,
        warming: Arc::new(AtomicBool::new(false)),
        data_dir: data_dir(),
        auto_spaced: AtomicBool::new(false),
        auto_space: AtomicBool::new(true),
        touch_quick_trigger: AtomicBool::new(false),
        touch_bindings: Default::default(),
    });
    install(&core);
    Some(core)
}

fn root(tag: &str) -> PathBuf {
    let r = std::env::temp_dir().join(format!("wind_mobile_cli_{tag}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&r);
    std::fs::create_dir_all(&r).unwrap();
    r
}

fn args(s: &str) -> Vec<String> {
    s.split_whitespace().map(String::from).collect()
}

/// 经协调器上注入的执行器跑（`wind.cli` 实际走的路径）
fn via_runner(core: &MobileCore, line: &str) -> wind_coordinator::handle_cmdbar::CliRun {
    let runner = core.coord.cli_runner().expect("应已注入执行器");
    runner(&args(line))
}

#[test]
fn schema_set_writes_the_split_switch_and_get_reads_it_back() {
    let r = root("set");
    let Some(core) = core_at(&r) else { return };
    let out = via_runner(&core, "schema set wubi86 engine.codetable.split_input true");
    assert_eq!(out.code, 0, "{}", out.stderr);
    assert!(out.stdout.contains("split_input = true"), "{}", out.stdout);

    let got = via_runner(&core, "schema get wubi86 engine.codetable.split_input");
    assert_eq!((got.code, got.stdout.as_str()), (0, "true"));

    let reset = via_runner(&core, "schema reset wubi86");
    assert_eq!(reset.code, 0, "{}", reset.stderr);
    let got = via_runner(&core, "schema get wubi86 engine.codetable.split_input");
    assert_eq!(got.stdout, "false", "恢复后回到默认");
    let _ = std::fs::remove_dir_all(&r);
}

/// 只认设置页列出的项：写任意键会被拒，并告诉用户怎么查
#[test]
fn schema_set_rejects_keys_the_settings_page_does_not_offer() {
    let r = root("reject");
    let Some(core) = core_at(&r) else { return };
    let out = via_runner(&core, "schema set wubi86 engine.codetable.no_such true");
    assert_eq!(out.code, 1);
    assert!(out.stderr.contains("schema get wubi86"), "{}", out.stderr);
    let bad = via_runner(
        &core,
        "schema set wubi86 engine.codetable.split_input maybe",
    );
    assert_eq!(bad.code, 1, "值不合法");
    let _ = std::fs::remove_dir_all(&r);
}

#[test]
fn unknown_subcommands_fail_loudly_with_usage() {
    let r = root("unknown");
    let Some(core) = core_at(&r) else { return };
    let out = via_runner(&core, "backup create");
    assert_eq!(out.code, 2);
    assert!(
        out.stderr.contains("backup") && out.stderr.contains("schema set"),
        "{}",
        out.stderr
    );
    assert_eq!(via_runner(&core, "schema bogus").code, 2);
    let _ = std::fs::remove_dir_all(&r);
}

#[test]
fn schema_list_marks_the_active_one() {
    let r = root("list");
    let Some(core) = core_at(&r) else { return };
    let out = via_runner(&core, "schema list");
    assert_eq!(out.code, 0);
    assert!(
        out.stdout
            .lines()
            .any(|l| l.starts_with('*') && l.contains("wubi86")),
        "{}",
        out.stdout
    );
    let _ = std::fs::remove_dir_all(&r);
}
