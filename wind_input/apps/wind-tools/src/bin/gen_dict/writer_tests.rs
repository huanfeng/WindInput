use super::*;

#[test]
fn civil_date_conversion_matches_known_days() {
    assert_eq!(civil_from_days(0), (1970, 1, 1), "epoch");
    assert_eq!(civil_from_days(19_723), (2024, 1, 1));
    assert_eq!(civil_from_days(19_782), (2024, 2, 29), "闰年 2 月 29 日");
    assert_eq!(civil_from_days(-1), (1969, 12, 31), "epoch 之前");
}

#[test]
fn today_is_well_formed() {
    let t = today_utc();
    assert_eq!(t.len(), 10, "YYYY-MM-DD: {t}");
    assert_eq!(t.matches('-').count(), 2);
    assert!(t.starts_with("20"), "本世纪内: {t}");
}

#[test]
fn main_dict_header_declares_column_order() {
    let dir = std::env::temp_dir().join("gen_dict_writer_test");
    std::fs::create_dir_all(&dir).unwrap();
    let p = dir.join("out.dict.yaml");
    let cfg = Config {
        unigram_path: "b".into(),
        output_path: "c".into(),
        output_name: "test_dict".into(),
        ..Default::default()
    };
    let entries = vec![Entry::new("中".into(), "khk".into(), 500, 0)];
    write_main_dict(&p, &entries, &cfg, "2026-01-01").unwrap();

    let s = std::fs::read_to_string(&p).unwrap();
    let (header, body) = s.split_once("\n...\n").expect("须有 ... 分隔");
    assert!(header.contains("name: test_dict"));
    assert!(header.contains("version: \"2026-01-01\""));
    assert!(!header.contains("sort:"), "不得写出 librime 的 sort: 键");
    assert!(
        header.contains("columns:\n  - code\n  - text\n  - weight"),
        "列序声明须与数据行一致"
    );
    assert_eq!(body, "khk\t中\t500\n", "数据行为 code\\ttext\\tweight");
}

#[test]
fn extra_dict_sorted_by_code_then_weight_desc() {
    let dir = std::env::temp_dir().join("gen_dict_writer_test");
    std::fs::create_dir_all(&dir).unwrap();
    let p = dir.join("extra.dict.yaml");
    let mut entries = vec![
        Entry::new("低".into(), "emoj".into(), 100, 0),
        Entry::new("高".into(), "emoj".into(), 200, 1),
        Entry::new("甲".into(), "aaaa".into(), 50, 2),
    ];
    write_extra_dict(&p, &mut entries, "t", Category::Emoji, "2026-01-01").unwrap();

    let s = std::fs::read_to_string(&p).unwrap();
    let body = s.split_once("\n...\n").unwrap().1;
    assert_eq!(
        body, "aaaa\t甲\t50\nemoj\t高\t200\nemoj\t低\t100\n",
        "编码升序，同码权重降序"
    );
}

#[test]
fn district_keeps_groups_order_and_admin_code() {
    use crate::source::DistrictRow;
    let dir = std::env::temp_dir().join(format!("gen_dict_district_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let dst = dir.join("wubi86_district.dict.yaml");
    let row = |t: &str, c: &str, k: &str| DistrictRow {
        text: t.into(),
        code: c.into(),
        weight: String::new(),
        comment: k.into(),
    };
    let rows = vec![
        row("## 北京市", "", ""),
        row("北京市", "uyym", "110000"),
        row("东城区", "afaq", "110101"),
        row("莒县", "akeg", ""),
    ];
    write_district_dict(&dst, &rows, "2026-12-05").unwrap();
    let text = std::fs::read_to_string(&dst).unwrap();
    assert!(text.contains("name: wubi86_district\n"));
    assert!(!text.contains("sort:"), "不得写 sort: 键");
    let body = text.split("...\n").nth(1).unwrap();
    assert_eq!(
        body,
        "## 北京市\n北京市\tuyym\t\t110000\n东城区\tafaq\t\t110101\n莒县\takeg\n"
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn rare_dict_uses_flat_weight_one() {
    let dir = std::env::temp_dir().join(format!("gen_dict_rare_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let dst = dir.join("wubi86_rare.dict.yaml");
    let entries = vec![
        Entry::new("㐀".into(), "ajjb".into(), 10, 0),
        Entry::new("㐁".into(), "bmkg".into(), 30, 1),
    ];
    write_rare_dict(&dst, &entries, "2026-12-05").unwrap();
    let text = std::fs::read_to_string(&dst).unwrap();
    assert!(text.contains("name: wubi86_rare\n"));
    assert_eq!(
        text.split("...\n").nth(1).unwrap(),
        "ajjb\t㐀\t1\nbmkg\t㐁\t1\n"
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn atomic_write_leaves_no_tmp_behind() {
    let dir = std::env::temp_dir().join("gen_dict_writer_test");
    std::fs::create_dir_all(&dir).unwrap();
    let p = dir.join("atomic.dict.yaml");
    let cfg = Config {
        unigram_path: "b".into(),
        output_path: "c".into(),
        ..Default::default()
    };
    write_main_dict(&p, &[], &cfg, "2026-01-01").unwrap();
    assert!(p.exists());
    assert!(
        !p.with_extension("tmp").exists(),
        "临时文件须已被 rename 消费"
    );
}
