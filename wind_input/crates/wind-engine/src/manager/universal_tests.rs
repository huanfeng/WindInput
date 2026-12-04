use super::*;

#[test]
fn only_codetable_with_rules_and_pinyin_can_derive() {
    assert_eq!(derive_kind("codetable", true), Some("codetable"));
    assert_eq!(derive_kind("codetable", false), None);
    assert_eq!(derive_kind("pinyin", false), Some("pinyin"));
    assert_eq!(derive_kind("english", true), None);
    assert_eq!(derive_kind("mixed", true), None);
}

#[test]
fn pinyin_family_shares_one_data_schema() {
    assert_eq!(data_schema_of("pinyin", "shuangpin"), PINYIN_DATA_SCHEMA);
    assert_eq!(data_schema_of("codetable", "wubi86"), "wubi86");
}

#[test]
fn derived_root_differs_per_user_dir() {
    if Config::cache_dir().is_none() {
        return;
    }
    let a = derived_root(Path::new("/a/data")).unwrap();
    let b = derived_root(Path::new("/b/data")).unwrap();
    assert_ne!(a, b);
    assert_eq!(a, derived_root(Path::new("/a/data")).unwrap());
}
