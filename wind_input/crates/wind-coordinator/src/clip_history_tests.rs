use super::*;

fn entry(id: &str, text: &str) -> ClipEntry {
    ClipEntry {
        id: id.into(),
        text: text.into(),
        from_name: Some("手机".into()),
        ts: 0,
        image: None,
    }
}

fn ids(h: &ClipHistory) -> Vec<&str> {
    h.list().iter().map(|e| e.id.as_str()).collect()
}

#[test]
fn push_dedups_by_id() {
    let mut h = ClipHistory::new(50);
    assert!(h.push(entry("a", "账号")));
    assert!(!h.push(entry("a", "账号")), "同 id 再到不算新条目");
    assert_eq!(ids(&h), ["a"]);
}

#[test]
fn cap_drops_oldest() {
    let mut h = ClipHistory::new(2);
    h.push(entry("a", "1"));
    h.push(entry("b", "2"));
    h.push(entry("c", "3"));
    assert_eq!(ids(&h), ["c", "b"]);
    // 被挤掉的 id 再到时按新条目收下
    assert!(h.push(entry("a", "1")));
    assert_eq!(ids(&h), ["a", "c"]);
}

#[test]
fn two_items_listed_newest_first() {
    let mut h = ClipHistory::new(50);
    h.push(entry("a", "账号"));
    h.push(entry("b", "密码"));
    let texts: Vec<_> = h.list().iter().map(|e| e.text.as_str()).collect();
    assert_eq!(texts, ["密码", "账号"], "两条都在、不合并，新的在前");
}

#[test]
fn zero_cap_is_clamped_to_one() {
    let mut h = ClipHistory::new(0);
    h.push(entry("a", "1"));
    assert_eq!(ids(&h), ["a"]);
}

fn received(texts: &[(&str, &str)]) -> ReceivedClips {
    let mut r = ReceivedClips::default();
    for (id, t) in texts {
        r.push(entry(id, t));
    }
    r
}

fn text_of(v: Option<SyncClip>) -> Option<String> {
    v.map(|c| c.text)
}

/// 显示后又到了新条目：选中第 n 条上屏的仍是当时显示的那条（按 id 记），而不是挤到第 n 位的新条目。
#[test]
fn commit_follows_what_was_shown_when_new_items_arrive() {
    let mut r = received(&[("a", "账号")]);
    r.begin_build();
    assert_eq!(text_of(r.for_display("cojt", 1)).as_deref(), Some("账号"));
    r.push(entry("b", "密码"));
    assert_eq!(text_of(r.for_commit("cojt", 1)).as_deref(), Some("账号"));
    // 一次候选构建内只取一次快照：同一构建里再问第 1 条仍是显示时那条
    assert_eq!(text_of(r.for_display("cojt", 1)).as_deref(), Some("账号"));
    // 重建候选后按新的位次
    r.begin_build();
    assert_eq!(text_of(r.for_display("cojt", 1)).as_deref(), Some("密码"));
    assert_eq!(text_of(r.for_commit("cojt", 1)).as_deref(), Some("密码"));
    assert_eq!(text_of(r.for_commit("cojt", 2)).as_deref(), Some("账号"));
}

/// 不经显示的执行（热键、菜单、别的码上的命令）按当前位次取，不拿旧快照。
#[test]
fn commit_from_other_input_uses_current_rank() {
    let mut r = received(&[("a", "旧一")]);
    r.begin_build();
    r.for_display("cojt", 1);
    r.push(entry("b", "新二"));
    r.push(entry("c", "新三"));
    assert_eq!(text_of(r.for_commit("", 1)).as_deref(), Some("新三"));
    assert_eq!(text_of(r.for_commit("coj", 1)).as_deref(), Some("新三"));
}

/// 显示过的那条已被挤出历史：什么都不上屏，不顺延到别的条目。
#[test]
fn shown_item_evicted_commits_nothing() {
    let mut r = ReceivedClips::default();
    r.push(entry("a", "旧"));
    r.begin_build();
    r.for_display("cojt", 1);
    for i in 0..DESKTOP_CLIP_CAP {
        r.push(entry(&format!("n{i}"), "新"));
    }
    assert_eq!(r.for_commit("cojt", 1), None);
}

#[test]
fn never_shown_commits_by_current_rank() {
    let r = received(&[("a", "账号"), ("b", "密码")]);
    assert_eq!(text_of(r.for_commit("cojt", 1)).as_deref(), Some("密码"));
    assert_eq!(r.for_commit("cojt", 3), None);
    assert_eq!(r.for_commit("cojt", 0), None);
}

#[test]
fn clear_drops_history_and_snapshot() {
    let mut r = received(&[("a", "账号")]);
    r.begin_build();
    r.for_display("cojt", 1);
    r.clear();
    assert!(r.history().list().is_empty());
    assert_eq!(r.for_commit("cojt", 1), None);
    // 清掉后同 id 再到按新条目收
    assert!(r.push(entry("a", "账号")));
}

/// Debug 输出不带正文（可能是密码）。
#[test]
fn debug_never_prints_text() {
    let mut r = received(&[("a", "secret-pw")]);
    r.begin_build();
    r.for_display("cojt", 1);
    let all = format!("{:?} {:?} {:?}", r, r.history(), entry("a", "secret-pw"));
    assert!(!all.contains("secret"), "{all}");
}

#[test]
fn received_entry_without_name_reports_empty_device() {
    let mut r = ReceivedClips::default();
    r.push(ClipEntry {
        from_name: None,
        ..entry("a", "x")
    });
    assert_eq!(r.for_display("cojt", 1), Some(SyncClip::text("", "x")));
}

#[test]
fn desktop_history_holds_fifty() {
    let mut r = ReceivedClips::default();
    for i in 0..60 {
        r.push(entry(&i.to_string(), "x"));
    }
    assert_eq!(r.history().list().len(), DESKTOP_CLIP_CAP);
    assert_eq!(DESKTOP_CLIP_CAP, 50);
}

fn image(id: &str, size: u32) -> ClipEntry {
    ClipEntry {
        image: Some(ClipImage {
            from_dev: "pc-a".into(),
            size,
        }),
        ..entry(id, "")
    }
}

#[test]
fn image_entry_reports_size_and_resolves_by_shown_id() {
    let mut r = ReceivedClips::default();
    r.push(entry("t", "文字"));
    r.push(image("i", 2048));
    assert_eq!(
        r.for_display("cojt", 1),
        Some(SyncClip::image("手机", 2048))
    );
    // 显示后又到一张：选中第 1 条取的仍是显示时的那张
    r.push(image("j", 4096));
    assert_eq!(r.image_for_commit("cojt", 1).as_deref(), Some("i"));
    // 文字条目不是图片
    assert_eq!(r.image_for_commit("cojt", 2), None);
    // 不经显示按当前位次
    assert_eq!(r.image_for_commit("", 1).as_deref(), Some("j"));
}

#[test]
fn debug_of_image_entry_prints_size_only() {
    let d = format!("{:?}", image("i", 77));
    assert!(d.contains("77"), "{d}");
}
