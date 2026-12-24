use super::*;

fn item(id: &str, text: &str) -> ClipItem {
    ClipItem {
        id: id.into(),
        from: "pc-a".into(),
        ts: 1,
        text: text.into(),
    }
}

fn ids(v: &[ClipItem]) -> Vec<&str> {
    v.iter().map(|i| i.id.as_str()).collect()
}

#[test]
fn pending_is_in_order_and_per_peer() {
    let b = ClipBacklog::default();
    let now = Instant::now();
    b.push(item("1", "a"), now);
    b.push(item("2", "b"), now);
    assert_eq!(ids(&b.pending_for("pc-b", "pc-a", now)), ["1", "2"]);
    b.ack("1", "pc-b");
    assert_eq!(ids(&b.pending_for("pc-b", "pc-a", now)), ["2"]);
    // 别的设备不受影响
    assert_eq!(ids(&b.pending_for("pc-c", "pc-a", now)), ["1", "2"]);
}

#[test]
fn keeps_at_most_ten_newest() {
    let b = ClipBacklog::default();
    let now = Instant::now();
    for i in 0..=MAX_ITEMS {
        b.push(item(&i.to_string(), "t"), now);
    }
    let p = b.pending_for("pc-b", "pc-a", now);
    assert_eq!(p.len(), MAX_ITEMS);
    assert_eq!(p[0].id, "1", "满了丢最旧的");
}

#[test]
fn items_older_than_ttl_are_dropped() {
    let b = ClipBacklog::default();
    let t0 = Instant::now();
    b.push(item("old", "t"), t0);
    b.push(item("new", "t"), t0 + Duration::from_secs(5 * 60));
    let later = t0 + TTL + Duration::from_secs(1);
    assert_eq!(ids(&b.pending_for("pc-b", "pc-a", later)), ["new"]);
    assert!(!b.contains("old"));
}

#[test]
fn queue_local_filters_like_the_engine() {
    let b = ClipBacklog::default();
    let now = Instant::now();
    let plain = CopyFlags::default();
    assert!(!b.queue_local("pc-a", "密码", CopyFlags { excluded: true }, now));
    assert!(!b.queue_local("pc-a", "   ", plain, now));
    assert!(!b.queue_local("pc-a", &"x".repeat(MAX_TEXT + 1), plain, now));
    assert!(b.queue_local("pc-a", "正常", plain, now));
    // 与上一次发出的相同不重复排
    assert!(!b.queue_local("pc-a", "正常", plain, now));
    // 刚写入系统剪贴板的（收到的）内容不排（防回弹）
    b.note_received(filter::text_hash("收到的"));
    assert!(!b.queue_local("pc-a", "收到的", plain, now));
    let p = b.pending_for("pc-b", "pc-a", now);
    assert_eq!(p.len(), 1);
    assert_eq!(p[0].text, "正常");
    assert_eq!(p[0].from, "pc-a");
    assert!(p[0].id.starts_with("pc-a-"));
}

#[test]
fn seen_ids_are_bounded_and_survive() {
    let b = ClipBacklog::default();
    assert!(b.first_sight("x"));
    assert!(!b.first_sight("x"));
    for i in 0..RECENT_IDS {
        b.first_sight(&format!("i{i}"));
    }
    assert!(b.first_sight("x"), "挤出窗口后再到算新的");
}

#[test]
fn clear_drops_items_and_filter_state() {
    let b = ClipBacklog::default();
    let now = Instant::now();
    assert!(b.queue_local("pc-a", "一", CopyFlags::default(), now));
    b.clear();
    assert!(b.pending_for("pc-b", "pc-a", now).is_empty());
    assert!(b.queue_local("pc-a", "一", CopyFlags::default(), now));
}

/// 本机换了设备号：旧号发出的条目不再补发（对端会按来源与通道身份不符拒收，堵住后面的新条目）。
#[test]
fn items_from_old_device_id_are_not_pending() {
    let b = ClipBacklog::default();
    let now = Instant::now();
    b.push(item("old", "旧号的"), now);
    assert_eq!(ids(&b.pending_for("pc-b", "pc-a", now)), ["old"]);
    assert!(b.pending_for("pc-b", "pc-a-7", now).is_empty());
}

/// 回是否新增了登记：已登记过的不算（撤回时据此只撤自己加的）。
#[test]
fn note_written_reports_new_registration() {
    let b = ClipBacklog::default();
    assert!(b.note_written(7));
    assert!(!b.note_written(7));
    b.note_received(9);
    assert!(!b.note_written(9));
}
