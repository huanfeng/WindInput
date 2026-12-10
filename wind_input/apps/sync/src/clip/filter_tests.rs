use super::*;

const PLAIN: CopyFlags = CopyFlags { excluded: false };

#[test]
fn filter_blocks_excluded_empty_oversize_duplicate() {
    assert!(should_send("hello", PLAIN, None, None));
    // 密码管理器标记
    assert!(!should_send(
        "hunter2",
        CopyFlags { excluded: true },
        None,
        None
    ));
    // 空白
    assert!(!should_send("", PLAIN, None, None));
    assert!(!should_send(" \n\t　", PLAIN, None, None));
    // 超长：恰好上限可发，多一字节不发
    let max = "a".repeat(MAX_TEXT);
    assert!(should_send(&max, PLAIN, None, None));
    assert!(!should_send(&format!("{max}a"), PLAIN, None, None));
    // 与上次发出相同
    assert!(!should_send("hello", PLAIN, Some("hello"), None));
    assert!(should_send("hello", PLAIN, Some("hell"), None));
    // 与刚收到 / 写入的相同
    assert!(!should_send("hello", PLAIN, None, Some(text_hash("hello"))));
    assert!(should_send("hello", PLAIN, None, Some(text_hash("other"))));
}
