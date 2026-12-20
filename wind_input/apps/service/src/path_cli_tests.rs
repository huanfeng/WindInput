use super::*;
use std::path::PathBuf;

fn fake(name: &str) -> Option<PathBuf> {
    match name {
        "APP_DIR" => Some(PathBuf::from("/opt/wind")),
        "USER_DATA" => Some(PathBuf::from("/srv/wind-user/.config/wind")),
        _ => None,
    }
}

/// 大小写放宽只在 CLI 参数这一侧；规范化后必须回到表里的写法，否则查不到目录。
#[test]
fn canonical_name_ignores_case_and_rejects_unknown() {
    assert_eq!(canonical_name("app_dir"), Some("APP_DIR"));
    assert_eq!(canonical_name("User_Data"), Some("USER_DATA"));
    assert_eq!(canonical_name("LOCAL_DATA"), Some("LOCAL_DATA"));
    assert_eq!(canonical_name("APPDIR"), None);
    assert_eq!(canonical_name("${APP_DIR}"), None);
}

/// 列表覆盖变量表的每一项：表里新增变量时 path 自动带上，不会漏。
#[test]
fn list_covers_every_dir_var() {
    let (lines, missing) = list_lines(|_| Some(PathBuf::from("/x")));
    assert!(missing.is_empty());
    let names: Vec<_> = lines.iter().map(|l| l.split_once('=').unwrap().0).collect();
    assert_eq!(names, wind_config::dir_var_names());
}

/// 无法定位的项不进 stdout 行（脚本拿到空路径会写错位置），单独报告。
#[test]
fn list_separates_unlocatable() {
    let (lines, missing) = list_lines(fake);
    assert_eq!(
        lines,
        ["APP_DIR=/opt/wind", "USER_DATA=/srv/wind-user/.config/wind"]
    );
    assert_eq!(missing, ["LOCAL_DATA"]);
}

/// JSON 含全部变量，无法定位的为 null 而不是缺键。
#[test]
fn json_has_all_keys_with_null_for_unlocatable() {
    let obj = json_value(fake);
    assert_eq!(obj.len(), wind_config::dir_var_names().len());
    assert_eq!(obj["APP_DIR"], "/opt/wind");
    assert!(obj["LOCAL_DATA"].is_null());
}

#[test]
fn exit_codes() {
    assert_eq!(single("app_dir", fake), 0);
    assert_eq!(single("LOCAL_DATA", fake), 1);
    assert_eq!(single("NOPE", fake), 2);
    assert_eq!(list(fake), 1);
    assert_eq!(json(fake), 0);
    let args = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    assert_eq!(run(&args(&["APP_DIR", "USER_DATA"])), 2);
    assert_eq!(run(&args(&["--bogus"])), 2);
}
