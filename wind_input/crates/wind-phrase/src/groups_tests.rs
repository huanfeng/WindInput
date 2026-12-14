use super::*;
use crate::{PhraseHost, PhraseLayer, PhraseScope, PhraseSeed};

/// 文件头四个键都读出来；条目按平台过滤，`total` 仍是全部条数（安卓专用包在电脑上也算可导入）。
#[test]
fn parse_reads_header_and_filters_platform() {
    let d = parse_group_doc_for(
        "name = \" 日期 \"\nversion = \"2\"\nenabled = false\noff_schemas = [\"wubi86\"]\n\n\
         [[phrases]]\ncode = \"a\"\ntext = \"甲\"\n\n\
         [[phrases]]\ncode = \"b\"\ntext = \"乙\"\nplatform = \"android\"\n",
        "linux",
    )
    .unwrap();
    assert_eq!((d.name.as_str(), d.version.as_str()), ("日期", "2"));
    assert_eq!(d.enabled, Some(false));
    assert_eq!(d.off_schemas.as_deref(), Some(&["wubi86".to_string()][..]));
    assert_eq!(d.entries.len(), 1);
    assert_eq!(d.total, 2);
    let bare = parse_group_doc_for("[[phrases]]\ncode = \"a\"\ntext = \"甲\"\n", "linux").unwrap();
    assert_eq!(
        (bare.enabled, bare.off_schemas),
        (None, None),
        "缺省 = 不覆盖"
    );
}

/// 坏 TOML、缺 code / text 报错（导入前要拦住）；没有条目不算错。
#[test]
fn parse_rejects_bad_content() {
    assert!(parse_group_doc("[[phrases]\n").is_err());
    assert!(parse_group_doc("[[phrases]]\ncode = \"a\"\n").is_err());
    assert!(parse_group_doc("[[phrases]]\ncode = \"a\"\ntext = \"\"\n").is_err());
    assert_eq!(parse_group_doc("name = \"x\"\n").unwrap().total, 0);
}

fn seed(code: &str, text: &str, group: &str) -> PhraseSeed {
    PhraseSeed {
        code: code.into(),
        text: text.into(),
        weight: 1000,
        is_system: !group.is_empty(),
        group: group.into(),
        ..Default::default()
    }
}

fn rule(id: &str, enabled: bool, off: &[&str]) -> PhraseGroupRule {
    PhraseGroupRule {
        id: id.into(),
        enabled,
        off_schemas: off.iter().map(|s| s.to_string()).collect(),
    }
}

fn scope(schema: &str) -> PhraseScope<'_> {
    PhraseScope {
        schema,
        ..PhraseScope::ALL
    }
}

fn texts(l: &PhraseLayer, code: &str, schema: &str) -> Vec<String> {
    l.lookup(code, &[], &PhraseHost::empty(), &scope(schema))
        .into_iter()
        .map(|h| h.text)
        .collect()
}

/// 组在某方案下关闭：该方案里查询、前缀、精确码、更长后继四个判据都看不到它；别的方案照常，
/// 用户短语（无组）不受影响。漏判任一处，顶码 / 自动上屏会被看不见的短语否决。
#[test]
fn off_schemas_hides_group_in_that_schema_only() {
    let l = PhraseLayer::from_records_grouped(
        [
            seed("dt", "日期", "datetime"),
            seed("dtx", "日期长", "datetime"),
            seed("dt", "我的", ""),
        ],
        vec![rule("datetime", true, &["wubi86"])],
    );
    assert_eq!(texts(&l, "dt", "pinyin"), ["日期", "我的"]);
    assert_eq!(texts(&l, "dt", "wubi86"), ["我的"]);
    assert!(l.has_longer_code("dt", &scope("pinyin")));
    assert!(!l.has_longer_code("dt", &scope("wubi86")));
    assert!(l.has_exact_code("dtx", &scope("pinyin")));
    assert!(!l.has_exact_code("dtx", &scope("wubi86")));
    let prefix: Vec<String> = l
        .lookup_prefix("d", &[], 1, &scope("wubi86"))
        .into_iter()
        .map(|h| h.text)
        .collect();
    assert_eq!(prefix, ["我的"]);
}

/// 关着的组整组不进层；记录的组 id 不在规则表里 ⇒ 不受约束。
#[test]
fn disabled_group_is_dropped_and_unknown_group_kept() {
    let l = PhraseLayer::from_records_grouped(
        [seed("a", "关", "off"), seed("a", "未登记", "nope")],
        vec![rule("off", false, &[])],
    );
    assert_eq!(texts(&l, "a", "x"), ["未登记"]);
    assert!(
        l.admits_everything(&scope("x")),
        "关着的组不挡全表扫描的快路径"
    );
}

#[test]
fn rule_admits_by_enabled_and_schema() {
    assert!(rule("g", true, &["a"]).admits("b"));
    assert!(!rule("g", true, &["a"]).admits("a"));
    assert!(!rule("g", false, &[]).admits("b"));
}
