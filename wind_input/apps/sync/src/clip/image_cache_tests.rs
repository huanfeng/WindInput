use super::*;

fn cache(max_total: u64, ttl: Duration) -> (tempfile::TempDir, ImageCache) {
    let d = tempfile::tempdir().unwrap();
    let c = ImageCache::new(d.path().join("clip-images"), max_total, ttl);
    (d, c)
}

#[test]
fn get_after_put() {
    let (_d, mut c) = cache(DEFAULT_MAX_TOTAL, DEFAULT_TTL);
    c.put("a", b"png bytes").unwrap();
    assert_eq!(c.get("a").as_deref(), Some(&b"png bytes"[..]));
    assert_eq!(c.get("b"), None);
}

#[test]
fn cache_rejects_over_10mb() {
    let (_d, mut c) = cache(DEFAULT_MAX_TOTAL, DEFAULT_TTL);
    assert!(c.put("big", &vec![0u8; MAX_IMAGE + 1]).is_err());
    assert_eq!(c.get("big"), None);
    c.put("edge", &vec![1u8; MAX_IMAGE]).unwrap();
    assert_eq!(c.get("edge").map(|b| b.len()), Some(MAX_IMAGE));
}

#[test]
fn cache_expires_after_ttl() {
    let (_d, mut c) = cache(DEFAULT_MAX_TOTAL, Duration::from_millis(200));
    c.put("a", b"x").unwrap();
    c.purge_expired(Instant::now());
    assert!(c.get("a").is_some());
    c.purge_expired(Instant::now() + Duration::from_millis(300));
    assert_eq!(c.get("a"), None);
    // 没调 purge 也不给过期的
    c.put("b", b"y").unwrap();
    std::thread::sleep(Duration::from_millis(250));
    assert_eq!(c.get("b"), None);
}

#[test]
fn cache_total_cap_evicts_oldest() {
    let (_d, mut c) = cache(25, DEFAULT_TTL);
    c.put("1", &[1; 10]).unwrap();
    c.put("2", &[2; 10]).unwrap();
    c.put("3", &[3; 10]).unwrap();
    assert_eq!(c.get("1"), None);
    assert!(c.get("2").is_some());
    assert!(c.get("3").is_some());
}

#[test]
fn files_on_disk_are_not_plaintext_and_leftovers_are_cleared() {
    let d = tempfile::tempdir().unwrap();
    let dir = d.path().join("clip-images");
    {
        let mut c = ImageCache::new(dir.clone(), DEFAULT_MAX_TOTAL, DEFAULT_TTL);
        let secret = b"\x89PNG secret-pixels-0123456789";
        c.put("a", secret).unwrap();
        let files: Vec<_> = std::fs::read_dir(&dir).unwrap().flatten().collect();
        assert_eq!(files.len(), 1);
        let raw = std::fs::read(files[0].path()).unwrap();
        assert!(!raw.windows(13).any(|w| w == b"secret-pixels"));
        std::fs::write(dir.join("stale.bin"), b"old").unwrap();
        std::mem::forget(c); // 模拟进程被杀：Drop 没机会清
    }
    let _c = ImageCache::new(dir.clone(), DEFAULT_MAX_TOTAL, DEFAULT_TTL);
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
}

#[test]
fn file_names_are_prefixed_per_instance() {
    let d = tempfile::tempdir().unwrap();
    let name = |sub: &str| {
        let dir = d.path().join(sub);
        let mut c = ImageCache::new(dir.clone(), DEFAULT_MAX_TOTAL, DEFAULT_TTL);
        c.put("a", b"x").unwrap();
        let n = std::fs::read_dir(&dir).unwrap().flatten().next().unwrap();
        std::mem::forget(c);
        n.file_name().into_string().unwrap()
    };
    let (a, b) = (name("one"), name("two"));
    // 文件名不可预测：别的程序猜不到下一个，两个实例也不会撞名
    assert_ne!(a, b);
    assert!(a.len() > "1.bin".len(), "{a}");
}
