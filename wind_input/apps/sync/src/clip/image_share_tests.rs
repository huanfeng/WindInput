use super::*;

#[test]
fn offer_table_keeps_newest_32() {
    let mut t = OfferTable::new(MAX_OFFERS, OFFER_TTL);
    let now = Instant::now();
    for i in 0..=MAX_OFFERS {
        t.push(&format!("id{i}"), "pc-a", 10, now);
    }
    assert_eq!(t.get("id0", now), None, "满了丢最旧的");
    assert_eq!(t.get("id1", now), Some(("pc-a".into(), 10)));
    assert_eq!(
        t.get(&format!("id{MAX_OFFERS}"), now),
        Some(("pc-a".into(), 10))
    );
}

#[test]
fn expired_offer_cannot_be_fetched() {
    let mut t = OfferTable::new(MAX_OFFERS, Duration::from_secs(60));
    let now = Instant::now();
    t.push("a", "pc-a", 1, now);
    assert!(t.get("a", now + Duration::from_secs(59)).is_some());
    assert_eq!(t.get("a", now + Duration::from_secs(60)), None);
    // 过期的在下次收下新预告时清掉
    t.push("b", "pc-a", 1, now + Duration::from_secs(61));
    assert_eq!(t.len(), 1);
}

#[test]
fn lan_only_is_noted_once_per_share() {
    let s = ImageShare::new(None);
    assert!(s.note_lan_only());
    assert!(!s.note_lan_only());
}
