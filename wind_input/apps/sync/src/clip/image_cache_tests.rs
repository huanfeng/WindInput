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
fn cache_rejects_over_single_limit() {
    let (_d, mut c) = cache(DEFAULT_MAX_TOTAL, DEFAULT_TTL);
    c.set_single_limit(1 << 20);
    assert!(c.put("big", &vec![0u8; (1 << 20) + 1]).is_err());
    assert_eq!(c.get("big"), None);
    c.put("edge", &vec![1u8; 1 << 20]).unwrap();
    assert_eq!(c.get("edge").map(|b| b.len()), Some(1 << 20));
}

/// 总量上限随单张上限放宽到两倍，不低于建缓存时给的值；单张不超过绝对上限。
#[test]
fn total_follows_single_limit() {
    let (_d, mut c) = cache(DEFAULT_MAX_TOTAL, DEFAULT_TTL);
    c.set_single_limit(10 << 20);
    assert_eq!(c.max_total(), DEFAULT_MAX_TOTAL);
    c.set_single_limit(120 << 20);
    assert_eq!(c.max_total(), 240 << 20);
    c.set_single_limit(usize::MAX);
    assert_eq!(c.max_total(), 2 * MAX_IMAGE as u64);
    c.set_single_limit(1 << 20);
    assert_eq!(c.max_total(), DEFAULT_MAX_TOTAL);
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

/// 预取来的不覆盖本机已有的同 id 图片；预取来的之间可以替换。
#[test]
fn received_does_not_overwrite_local() {
    let (_d, mut c) = cache(DEFAULT_MAX_TOTAL, DEFAULT_TTL);
    c.put("a", b"mine").unwrap();
    assert!(c.put_for("a", b"theirs", Audience::Received).is_err());
    assert_eq!(c.get("a").as_deref(), Some(&b"mine"[..]));
    assert_eq!(c.audience("a"), Some(Audience::Circle));
    c.put_for("r", b"one", Audience::Received).unwrap();
    c.put_for("r", b"two", Audience::Received).unwrap();
    assert_eq!(c.get("r").as_deref(), Some(&b"two"[..]));
}
