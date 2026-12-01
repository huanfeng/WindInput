use super::*;
use crate::backend::MemBackend;
use crate::crypto::Dek;

fn sample() -> DeviceInfo {
    DeviceInfo {
        name: "n".into(),
        platform: "windows".into(),
        app_version: "1.2.3".into(),
        caps: vec!["files".into()],
        last_seen: 42,
        group: String::new(),
        group_name: String::new(),
        group_name_at: 0,
        level: 1,
    }
}

#[test]
fn put_then_list_roundtrip() {
    let b = MemBackend::new();
    let k = Dek::generate().devinfo_key();
    put_device_info(&b, &k, "d1", &sample()).unwrap();
    let l = list_devices(&b, &k).unwrap();
    assert_eq!(l.len(), 1);
    assert_eq!(l[0].0, "d1");
    assert_eq!(l[0].1.as_ref().unwrap(), &sample());
}

#[test]
fn foreign_key_makes_info_unreadable_not_the_listing_fail() {
    let b = MemBackend::new();
    put_device_info(&b, &Dek::generate().devinfo_key(), "d1", &sample()).unwrap();
    let l = list_devices(&b, &Dek::generate().devinfo_key()).unwrap();
    assert!(l[0].1.is_err());
}

#[test]
fn info_moved_to_another_device_id_is_rejected() {
    let b = MemBackend::new();
    let k = Dek::generate().devinfo_key();
    put_device_info(&b, &k, "d1", &sample()).unwrap();
    let raw = b.raw_get(&manifest::device_info_key("d1")).unwrap();
    b.raw_put(&manifest::device_info_key("d2"), raw);
    let l = list_devices(&b, &k).unwrap();
    assert!(l.iter().find(|(d, _)| d == "d1").unwrap().1.is_ok());
    assert!(l.iter().find(|(d, _)| d == "d2").unwrap().1.is_err());
}

#[test]
fn files_subkey_cannot_open_info() {
    let b = MemBackend::new();
    let dek = Dek::generate();
    put_device_info(&b, &dek.devinfo_key(), "d1", &sample()).unwrap();
    let raw = b.raw_get(&manifest::device_info_key("d1")).unwrap();
    assert!(
        crate::crypto::open(
            &dek.files_key(),
            crate::crypto::ObjKind::DevInfo,
            "d1",
            &raw
        )
        .is_err()
    );
}

#[test]
fn remove_only_touches_that_device_and_rejects_bad_ids() {
    let b = MemBackend::new();
    let k = Dek::generate().devinfo_key();
    put_device_info(&b, &k, "ab", &sample()).unwrap();
    put_device_info(&b, &k, "abc", &sample()).unwrap();
    b.raw_put(&manifest::manifest_key("ab", 3), vec![1]);
    b.raw_put(&manifest::blob_key("x"), vec![1]);
    assert_eq!(remove_device(&b, "ab").unwrap(), 2);
    assert_eq!(b.keys(&manifest::devices_prefix()).len(), 1);
    assert_eq!(b.keys(&manifest::blobs_prefix()).len(), 1);
    assert!(remove_device(&b, "../x").is_err());
    assert!(remove_device(&b, "").is_err());
}

fn grouped(group: &str, name: &str, at: u64) -> DeviceInfo {
    DeviceInfo {
        group: group.into(),
        group_name: name.into(),
        group_name_at: at,
        ..sample()
    }
}

fn roster() -> Vec<DeviceEntry> {
    vec![
        ("a".into(), Ok(grouped("home", "个人", 5))),
        ("b".into(), Ok(grouped("home", "个人电脑", 9))),
        ("c".into(), Ok(grouped("office", "", 0))),
    ]
}

#[test]
fn group_name_comes_from_latest_member() {
    assert_eq!(group_name_of(&roster(), "home"), Some("个人电脑".into()));
    assert_eq!(group_name_of(&roster(), "x"), None);
}

#[test]
fn group_name_tie_takes_smaller_device_id_and_skips_unreadable() {
    let r: Vec<DeviceEntry> = vec![
        ("a".into(), Err(SyncError::Local("坏".into()))),
        ("b".into(), Ok(grouped("g", "乙", 3))),
        ("c".into(), Ok(grouped("g", "丙", 3))),
    ];
    assert_eq!(group_name_of(&r, "g"), Some("乙".into()));
}

#[test]
fn old_info_without_group_fields_still_parses() {
    let v: DeviceInfo = serde_json::from_str(
        r#"{"name":"n","platform":"p","app_version":"v","caps":[],"last_seen":1}"#,
    )
    .unwrap();
    assert_eq!(v.group, "");
    assert_eq!(v.group_name_at, 0);
}

#[test]
fn id_taken_reflects_remote_objects() {
    let b = MemBackend::new();
    let k = Dek::generate().devinfo_key();
    put_device_info(&b, &k, "d1", &sample()).unwrap();
    assert!(id_taken(&b, "d1").unwrap());
    assert!(!id_taken(&b, "d2").unwrap());
    assert!(!id_taken(&b, "d").unwrap());
}

#[test]
fn remove_skips_keys_outside_the_device_dir() {
    let b = MemBackend::new();
    put_device_info(&b, &Dek::generate().devinfo_key(), "ab", &sample()).unwrap();
    b.raw_put(&manifest::blob_key("x"), vec![1]);
    b.raw_put(&manifest::manifest_key("abc", 1), vec![1]);
    let sloppy = crate::backend::ListIgnoresPrefix(b.clone());
    assert_eq!(remove_device(&sloppy, "ab").unwrap(), 1);
    assert_eq!(b.keys(&manifest::blobs_prefix()).len(), 1);
    assert_eq!(b.keys(&manifest::device_dir_prefix("abc")).len(), 1);
}

/// 每次读取都慢一点的后端：名册里几台设备的 info 要并行读，不能一台台排队。
struct SlowGet(MemBackend);

impl crate::backend::Backend for SlowGet {
    fn list(
        &self,
        prefix: &str,
    ) -> Result<Vec<crate::backend::ObjMeta>, crate::backend::BackendError> {
        self.0.list(prefix)
    }
    fn get(&self, key: &str) -> Result<Option<Vec<u8>>, crate::backend::BackendError> {
        std::thread::sleep(std::time::Duration::from_millis(100));
        self.0.get(key)
    }
    fn put(&self, key: &str, bytes: &[u8]) -> Result<(), crate::backend::BackendError> {
        self.0.put(key, bytes)
    }
    fn delete(&self, key: &str) -> Result<(), crate::backend::BackendError> {
        self.0.delete(key)
    }
}

#[test]
fn listing_reads_device_infos_concurrently_and_keeps_order_and_errors() {
    let mem = MemBackend::new();
    let k = Dek::generate().devinfo_key();
    for i in 0..8 {
        put_device_info(&mem, &k, &format!("d{i}"), &sample()).unwrap();
    }
    // d3 的 info 读不出（别的密钥写的）：只记在它自己那项上
    put_device_info(&mem, &Dek::generate().devinfo_key(), "d3", &sample()).unwrap();
    let b = SlowGet(mem);
    let t = std::time::Instant::now();
    let l = list_devices(&b, &k).unwrap();
    let took = t.elapsed();
    let ids: Vec<&str> = l.iter().map(|(d, _)| d.as_str()).collect();
    assert_eq!(
        ids,
        ["d0", "d1", "d2", "d3", "d4", "d5", "d6", "d7"],
        "按设备号排序"
    );
    assert!(l[3].1.is_err() && l.iter().filter(|(_, r)| r.is_ok()).count() == 7);
    // 串行至少 8 × 100 = 800ms
    assert!(
        took < std::time::Duration::from_millis(500),
        "应并行读取：{took:?}"
    );
}

/// 超过一批（8 台）的名册：分批读取不丢项、不乱序、错误项仍在原位。
#[test]
fn listing_more_devices_than_one_batch_keeps_everything_in_order() {
    let mem = MemBackend::new();
    let k = Dek::generate().devinfo_key();
    for i in 0..19 {
        put_device_info(&mem, &k, &format!("d{i:02}"), &sample()).unwrap();
    }
    put_device_info(&mem, &Dek::generate().devinfo_key(), "d09", &sample()).unwrap();
    let l = list_devices(&mem, &k).unwrap();
    let ids: Vec<String> = l.iter().map(|(d, _)| d.clone()).collect();
    assert_eq!(ids, (0..19).map(|i| format!("d{i:02}")).collect::<Vec<_>>());
    assert_eq!(l.iter().filter(|(_, r)| r.is_err()).count(), 1);
    assert!(l[9].1.is_err(), "错误项留在原位");
}
