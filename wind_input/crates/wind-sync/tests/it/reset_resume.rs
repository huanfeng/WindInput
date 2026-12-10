//! 重置远端中途失败后的恢复：meta 先删、新 meta 最后写，远端只会是「未初始化」或「已重置」，重试直接成功。

use wind_sync::backend::BackendError;
use wind_sync::crypto::Dek;
use wind_sync::{MemBackend, manifest, remote};

fn seeded() -> (MemBackend, Dek) {
    let b = MemBackend::new();
    let old = remote::init_remote(&b).unwrap();
    for i in 0..6 {
        b.raw_put(&format!("windinput-sync/v1/blobs/{i}"), vec![1]);
    }
    b.raw_put("other/keep", vec![1]);
    (b, old)
}

/// 删到一半失败：meta 已没有、对象部分残留；同密钥、新密钥重试都清干净。
#[test]
fn reset_retry_after_midway_failure_succeeds() {
    for same_key in [true, false] {
        let (b, _old) = seeded();
        let dek = Dek::generate();
        b.fail_delete_nth(4, BackendError::Transient("断网（桩）".into()));
        assert!(remote::reset_remote_with(&b, &dek).is_err());
        assert!(b.raw_get(&manifest::meta_key()).is_none());
        assert!(!b.keys("windinput-sync/v1/blobs/").is_empty());

        let retry = if same_key {
            dek.clone()
        } else {
            Dek::generate()
        };
        remote::reset_remote_with(&b, &retry).unwrap();
        assert_eq!(b.keys("windinput-sync/"), vec![manifest::meta_key()]);
        assert_eq!(b.keys("other/").len(), 1);
        assert_eq!(
            remote::join_with_key(&b, &retry.to_key_string()).unwrap(),
            retry
        );
    }
}

/// meta 已删而残留旧对象：直接建库成功，新库可被加入。
#[test]
fn init_over_leftovers_after_interrupted_reset() {
    let (b, _old) = seeded();
    b.fail_delete_nth(3, BackendError::RateLimited("限流（桩）".into()));
    assert!(remote::reset_remote(&b).is_err());
    assert!(b.raw_get(&manifest::meta_key()).is_none());

    let dek = remote::init_remote(&b).unwrap();
    assert_eq!(
        remote::join_with_key(&b, &dek.to_key_string()).unwrap(),
        dek
    );
}
