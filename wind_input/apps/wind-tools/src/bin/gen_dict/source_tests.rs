use super::*;
use crate::config::SourceFiles;

/// 在临时目录里写一个最小源仓，返回根目录。
struct Repo(std::path::PathBuf);

impl Repo {
    fn new(tag: &str) -> Self {
        let d = std::env::temp_dir().join(format!("gen_dict_src_{tag}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        Repo(d)
    }

    fn file(&self, rel: &str, columns: &str, body: &str) -> String {
        let p = self.0.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(
            &p,
            format!("# t\n---\nname: t\ncolumns: [{columns}]\n...\n{body}"),
        )
        .unwrap();
        rel.to_string()
    }
}

impl Drop for Repo {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn files(chars: &str, words: &str, overrides: &str) -> SourceFiles {
    SourceFiles {
        main_chars: vec![chars.into()],
        main_words: vec![words.into()],
        main_overrides: vec![overrides.into()],
        extra_words: String::new(),
        extra_codes: String::new(),
        extra_coded: Vec::new(),
        district_words: String::new(),
        rare_chars: Vec::new(),
    }
}

fn rows(set: &SourceSet) -> Vec<(String, String, i64)> {
    set.main
        .iter()
        .map(|e| (e.text.clone(), e.code.clone(), e.weight))
        .collect()
}

const CHARS: &str = "工\ta\t20\n工\taaaa\t30\n期\tadwe\t30\n蹒\tkhaw\t10\n跚\tkhmm\t10\n跳\tkhiq\t10\n跃\tkhtd\t10\n踀\tkhkh\t10\n";

#[test]
fn canonical_order_puts_empty_weight_first() {
    let r = Repo::new("empty_first");
    let c = r.file("c.dict.yaml", "text, code, weight, stem", CHARS);
    let w = r.file("w.dict.yaml", "text, weight", "跳跃\t60\n");
    let o = r.file("o.dict.yaml", "text, code, weight, stem", "蹒跚\tkhkh\n");
    let set = load_source(&r.0, &files(&c, &w, &o)).unwrap();
    let khkh: Vec<_> = rows(&set).into_iter().filter(|x| x.1 == "khkh").collect();
    assert_eq!(
        khkh,
        vec![
            ("蹒跚".into(), "khkh".into(), 10),
            ("跳跃".into(), "khkh".into(), 60),
            ("踀".into(), "khkh".into(), 10),
        ],
        "空权重排同码最前、按 10 计权；其余按权重降序"
    );
}

#[test]
fn char_before_word_on_equal_code_and_weight() {
    let r = Repo::new("char_first");
    let c = r.file(
        "c.dict.yaml",
        "text, code, weight",
        "工\taaaa\t10\n期\tadwe\t10\n朞\taaad\t10\n",
    );
    let w = r.file("w.dict.yaml", "text, weight", "工期\t10\n");
    let o = r.file("o.dict.yaml", "text, code, weight", "");
    let set = load_source(&r.0, &files(&c, &w, &o)).unwrap();
    let aaad: Vec<_> = rows(&set)
        .into_iter()
        .filter(|x| x.1 == "aaad")
        .map(|x| x.0)
        .collect();
    assert_eq!(aaad, vec!["朞".to_string(), "工期".to_string()]);
}

#[test]
fn base_words_get_rule_codes_from_full_codes() {
    let r = Repo::new("rule_codes");
    // 「工」首选是一级简码 a（权重更高），出码必须用全码 aaaa
    let c = r.file(
        "c.dict.yaml",
        "text, code, weight",
        "工\ta\t90\n工\taaaa\t30\n期\tadwe\t30\n",
    );
    let w = r.file("w.dict.yaml", "text, weight", "工期\t10\n");
    let o = r.file("o.dict.yaml", "text, code, weight", "");
    let set = load_source(&r.0, &files(&c, &w, &o)).unwrap();
    assert!(rows(&set).contains(&("工期".into(), "aaad".into(), 10)));
}

#[test]
fn word_with_both_rule_and_override_codes() {
    let r = Repo::new("both_codes");
    let c = r.file("c.dict.yaml", "text, code, weight", CHARS);
    let w = r.file("w.dict.yaml", "text, weight", "蹒跚\t20\n");
    let o = r.file("o.dict.yaml", "text, code, weight", "蹒跚\tkakm\t10\n");
    let set = load_source(&r.0, &files(&c, &w, &o)).unwrap();
    let mut codes: Vec<_> = set
        .main
        .iter()
        .filter(|e| e.text == "蹒跚")
        .map(|e| e.code.clone())
        .collect();
    codes.sort();
    assert_eq!(codes, vec!["kakm", "khkh"]);
}

#[test]
fn extra_keeps_file_order_and_applies_code_overrides() {
    let r = Repo::new("extra");
    let c = r.file("c.dict.yaml", "text, code, weight", CHARS);
    let w = r.file("w.dict.yaml", "text, weight", "");
    let o = r.file("o.dict.yaml", "text, code, weight", "");
    let ew = r.file(
        "ew.dict.yaml",
        "text, weight",
        "## 组\n跳跃\t5\n工期\n蹒跚\n",
    );
    let ec = r.file("ec.dict.yaml", "text, code", "工期\taaad\n");
    let ed = r.file("ed.dict.yaml", "text, code, weight", "AI\taiai\t3\n");
    let mut f = files(&c, &w, &o);
    f.extra_words = ew;
    f.extra_codes = ec;
    f.extra_coded = vec![ed];
    let set = load_source(&r.0, &f).unwrap();
    let got: Vec<_> = set
        .extra
        .iter()
        .map(|e| (e.text.as_str(), e.code.as_str(), e.weight, e.orig_pos))
        .collect();
    assert_eq!(
        got,
        vec![
            ("跳跃", "khkh", 5, 0),
            ("工期", "aaad", 0, 1),
            ("蹒跚", "khkh", 0, 2),
            ("AI", "aiai", 3, 3),
        ]
    );
}

#[test]
fn missing_char_in_word_is_error() {
    let r = Repo::new("missing");
    let c = r.file("c.dict.yaml", "text, code, weight", "工\taaaa\t30\n");
    let w = r.file("w.dict.yaml", "text, weight", "工期\t10\n");
    let o = r.file("o.dict.yaml", "text, code, weight", "");
    let err = load_source(&r.0, &files(&c, &w, &o))
        .err()
        .unwrap()
        .to_string();
    assert!(err.contains("工期") && err.contains("期"), "{err}");
}

#[test]
fn orig_pos_is_canonical_index() {
    let r = Repo::new("pos");
    let c = r.file("c.dict.yaml", "text, code, weight", CHARS);
    let w = r.file("w.dict.yaml", "text, weight", "跳跃\t60\n工期\t10\n");
    let o = r.file("o.dict.yaml", "text, code, weight", "");
    let set = load_source(&r.0, &files(&c, &w, &o)).unwrap();
    for (i, e) in set.main.iter().enumerate() {
        assert_eq!(e.orig_pos, i);
    }
    let codes: Vec<_> = set.main.iter().map(|e| e.code.as_str()).collect();
    let mut sorted = codes.clone();
    sorted.sort();
    assert_eq!(codes, sorted, "主表按编码升序");
}

#[test]
fn district_keeps_groups_and_derives_codes() {
    let r = Repo::new("district");
    let c = r.file("c.dict.yaml", "text, code, weight", CHARS);
    let w = r.file("w.dict.yaml", "text, weight", "");
    let o = r.file("o.dict.yaml", "text, code, weight", "");
    let d = r.file(
        "d.dict.yaml",
        "text, weight, comment",
        "## 组\n跳跃\t\t110000\n",
    );
    let mut f = files(&c, &w, &o);
    f.district_words = d;
    let set = load_source(&r.0, &f).unwrap();
    assert_eq!(set.district.len(), 2);
    assert_eq!(set.district[0].text, "## 组");
    assert_eq!(set.district[1].code, "khkh");
    assert_eq!(set.district[1].comment, "110000");
}

#[test]
fn missing_columns_header_is_error() {
    let r = Repo::new("nocols");
    let p = r.0.join("c.dict.yaml");
    std::fs::write(&p, "---\nname: t\n...\n工\taaaa\n").unwrap();
    let w = r.file("w.dict.yaml", "text, weight", "");
    let o = r.file("o.dict.yaml", "text, code, weight", "");
    assert!(load_source(&r.0, &files("c.dict.yaml", &w, &o)).is_err());
}
