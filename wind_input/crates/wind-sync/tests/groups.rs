//! 设备组命名空间：数据全员共享，设置按组隔离。

use wind_sync::backend::MemBackend;
use wind_sync::crypto::Dek;
use wind_sync::engine::{SyncCtx, sync_once};
use wind_sync::local::MemLocal;
use wind_sync::remote;
use wind_sync::scope::{DeviceClass, Namespace};
use wind_sync::state::SyncState;

const T0: u64 = 1_795_478_400;

struct Dev {
    ns: Namespace,
    local: MemLocal,
    state: SyncState,
    dek: Dek,
}

impl Dev {
    fn new(name: &str, group: &str, dek: &Dek) -> Dev {
        Dev::of_class(name, DeviceClass::Desktop, group, dek)
    }
    fn of_class(name: &str, class: DeviceClass, group: &str, dek: &Dek) -> Dev {
        Dev {
            ns: Namespace::new(class, group),
            local: MemLocal::new(),
            state: SyncState::new(name),
            dek: dek.clone(),
        }
    }
    fn sync(&mut self, b: &MemBackend) {
        let mut ctx = SyncCtx::new(T0, self.ns.clone());
        ctx.force = true;
        sync_once(b, &mut self.local, &mut self.state, &self.dek, &ctx).expect("同步应成功");
    }
}

fn round(devs: &mut [&mut Dev], b: &MemBackend) {
    for _ in 0..2 {
        for d in devs.iter_mut() {
            d.sync(b);
        }
    }
}

#[test]
fn two_groups_share_data_isolate_settings() {
    let b = MemBackend::new();
    let dek = remote::init_remote(&b).unwrap();
    let mut a = Dev::new("a", "home", &dek);
    let mut bb = Dev::new("b", "home", &dek);
    let mut c = Dev::new("c", "office", &dek);
    a.local.set("config.toml", "x=1");
    a.local.set("data/pinyin/user.dict.yaml", "词\t1");
    round(&mut [&mut a, &mut bb, &mut c], &b);
    assert_eq!(bb.local.text("config.toml").as_deref(), Some("x=1"));
    assert!(c.local.text("config.toml").is_none());
    for d in [&a, &bb, &c] {
        assert!(d.local.text("data/pinyin/user.dict.yaml").is_some());
    }
    c.local.set("config.toml", "x=2");
    round(&mut [&mut a, &mut bb, &mut c], &b);
    assert_eq!(a.local.text("config.toml").as_deref(), Some("x=1"));
    assert_eq!(bb.local.text("config.toml").as_deref(), Some("x=1"));
    assert_eq!(c.local.text("config.toml").as_deref(), Some("x=2"));
}

/// 同组两设备对设置文件造不可合并的冲突：同步成功、本机出现副本、下一轮仍成功。
#[test]
fn setting_conflict_copies_are_written_locally() {
    for path in ["config.toml", "data/pinyin/dicts.toml"] {
        let b = MemBackend::new();
        let dek = remote::init_remote(&b).unwrap();
        let mut a = Dev::new("a", "home", &dek);
        let mut bb = Dev::new("b", "home", &dek);
        a.local.set(path, "x = 1\n");
        round(&mut [&mut a, &mut bb], &b);
        // 远端是坏 TOML，本机另有修改：无法合并
        a.local.set(path, "x = [\n");
        a.sync(&b);
        bb.local.set(path, "x = 2\n");
        bb.sync(&b);
        let copies: Vec<String> = bb
            .local
            .files
            .keys()
            .filter(|p| p.contains(".conflict-a-"))
            .cloned()
            .collect();
        assert_eq!(copies.len(), 1, "{path}: {:?}", bb.local.files.keys());
        assert_eq!(bb.local.text(&copies[0]).as_deref(), Some("x = [\n"));
        assert!(!copies[0].starts_with("groups/"), "{}", copies[0]);
        bb.sync(&b);
        a.sync(&b);
    }
}

fn phone_files(d: &mut Dev) {
    d.local.set("mobile/keyboard.toml", "row_height = 48\n");
    d.local
        .set("mobile/skins/ink/skin.toml", "name = \"ink\"\n");
    d.local.set("mobile/layouts/t9.toml", "rows = 4\n");
}

/// 同组手机：mobile/ 下的设置与资源都互通。
#[test]
fn mobile_dir_syncs_within_group() {
    use DeviceClass::Mobile;
    let b = MemBackend::new();
    let dek = remote::init_remote(&b).unwrap();
    let mut a = Dev::of_class("a", Mobile, "phones", &dek);
    let mut c = Dev::of_class("c", Mobile, "phones", &dek);
    phone_files(&mut a);
    round(&mut [&mut a, &mut c], &b);
    assert_eq!(
        c.local.text("mobile/keyboard.toml").as_deref(),
        Some("row_height = 48\n")
    );
    assert!(c.local.text("mobile/skins/ink/skin.toml").is_some());
    assert!(c.local.text("mobile/layouts/t9.toml").is_some());
    assert!(
        a.state
            .files
            .contains_key("groups/phones/mobile/keyboard.toml")
    );
    assert!(
        a.state
            .files
            .contains_key("mobile/mobile/skins/ink/skin.toml")
    );
}

/// 异组手机：设置不互通，皮肤与布局互通；电脑收不到 mobile/ 下任何东西。
#[test]
fn mobile_dir_resources_cross_groups_settings_do_not() {
    use DeviceClass::{Desktop, Mobile};
    let b = MemBackend::new();
    let dek = remote::init_remote(&b).unwrap();
    let mut a = Dev::of_class("a", Mobile, "phone", &dek);
    let mut c = Dev::of_class("c", Mobile, "tablet", &dek);
    let mut pc = Dev::of_class("pc", Desktop, "pcs", &dek);
    phone_files(&mut a);
    round(&mut [&mut a, &mut c, &mut pc], &b);
    assert!(c.local.text("mobile/keyboard.toml").is_none());
    assert!(c.local.text("mobile/skins/ink/skin.toml").is_some());
    assert!(c.local.text("mobile/layouts/t9.toml").is_some());
    assert!(
        pc.local.files.keys().all(|k| !k.starts_with("mobile/")),
        "{:?}",
        pc.local.files.keys()
    );
    // 异组各改各的设置，互不覆盖
    c.local.set("mobile/keyboard.toml", "row_height = 60\n");
    round(&mut [&mut a, &mut c, &mut pc], &b);
    assert_eq!(
        a.local.text("mobile/keyboard.toml").as_deref(),
        Some("row_height = 48\n")
    );
    assert_eq!(
        c.local.text("mobile/keyboard.toml").as_deref(),
        Some("row_height = 60\n")
    );
}

/// 桌面与手机同名组：桌面收不到手机的 mobile/，自己本机的 mobile/ 也不上传、不被删。
#[test]
fn desktop_in_same_named_group_ignores_mobile_dir() {
    use DeviceClass::{Desktop, Mobile};
    let b = MemBackend::new();
    let dek = remote::init_remote(&b).unwrap();
    let mut ph = Dev::of_class("ph", Mobile, "g", &dek);
    let mut pc = Dev::of_class("pc", Desktop, "g", &dek);
    phone_files(&mut ph);
    pc.local.set("mobile/keyboard.toml", "pc\n");
    pc.local.set("mobile/skins/mine/skin.toml", "pc\n");
    round(&mut [&mut ph, &mut pc], &b);
    assert_eq!(
        pc.local.text("mobile/keyboard.toml").as_deref(),
        Some("pc\n")
    );
    assert!(pc.local.text("mobile/layouts/t9.toml").is_none());
    assert!(
        pc.state.files.keys().all(|k| !k.contains("mobile/")),
        "{:?}",
        pc.state.files.keys()
    );
    assert_eq!(
        ph.local.text("mobile/keyboard.toml").as_deref(),
        Some("row_height = 48\n")
    );
    assert!(ph.local.text("mobile/skins/mine/skin.toml").is_none());
}
