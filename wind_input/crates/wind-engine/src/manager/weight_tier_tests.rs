use super::*;

fn mem_dict(rows: &[(&str, &str, i32)]) -> CachedDict {
    static SEQ: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let dir = std::env::temp_dir().join(format!(
        "wi-tier-{}-{}",
        std::process::id(),
        SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let p = dir.join("t.dict.yaml");
    let mut body = String::from("---\nname: t\ncolumns: [code, text, weight]\n...\n");
    for (code, text, w) in rows {
        body.push_str(&format!("{code}\t{text}\t{w}\n"));
    }
    std::fs::write(&p, body).unwrap();
    let d = wind_dict::codetable::CodetableDict::load(&p).unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    CachedDict::Memory(d)
}

#[test]
fn tier_ignores_single_chars() {
    let mut rows: Vec<(String, String, i32)> = Vec::new();
    for i in 1..=100 {
        rows.push((format!("c{i}"), "中国".into(), i));
        // 单字高频不进分布
        rows.push((format!("d{i}"), "中".into(), 1_000_000));
    }
    let r: Vec<(&str, &str, i32)> = rows
        .iter()
        .map(|(a, b, c)| (a.as_str(), b.as_str(), *c))
        .collect();
    let t = tier_of_dict(&mem_dict(&r), "t", |w| w).unwrap();
    assert_eq!(t.to_scheme(wind_dict::weight_tier::TIER_TOP), 99);
}

#[test]
fn tier_applies_mapping() {
    let rows: Vec<(String, i32)> = (1..=100).map(|i| (format!("c{i}"), i)).collect();
    let r: Vec<(&str, &str, i32)> = rows.iter().map(|(c, w)| (c.as_str(), "词语", *w)).collect();
    let t = tier_of_dict(&mem_dict(&r), "x10", |w| w * 10).unwrap();
    assert_eq!(t.to_scheme(wind_dict::weight_tier::TIER_TOP), 990);
}
