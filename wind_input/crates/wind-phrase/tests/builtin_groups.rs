//! 随包短语组的枚举：按资源层取 `phrases/`，旧版单文件在就只认它。
//! 独立成二进制：`Config::set_dir_override` 改的是进程级全局。

use std::path::Path;
use wind_phrase::groups::builtin_group_files;

fn write(p: &Path, s: &str) {
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, s).unwrap();
}

#[test]
fn builtin_groups_from_dir_or_legacy_file() {
    let root = std::env::temp_dir().join(format!("wind_phrase_bgroups_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let user = root.join("user");
    std::fs::create_dir_all(&user).unwrap();
    wind_config::Config::set_dir_override(user.clone(), root.join("local"));
    let data = root.join("data");
    write(&data.join("phrases/b.phrases.toml"), "");
    write(&data.join("phrases/a.phrases.toml"), "");
    write(&data.join("phrases/note.txt"), "");
    // 用户层根下的 phrases/ 不是组目录（用户组在 data/phrases/，归 store）
    write(&user.join("phrases/u.phrases.toml"), "");

    let ids: Vec<String> = builtin_group_files(Some(&data))
        .into_iter()
        .map(|(id, _)| id)
        .collect();
    assert_eq!(ids, ["a", "b"]);

    // 安装层里与 phrases/ 并存的旧版单文件是覆盖升级的残留，不接管
    write(&data.join("system.phrases.toml"), "");
    assert_eq!(builtin_group_files(Some(&data)).len(), 2);

    // 旧版单文件（定制版、用户覆盖）在 ⇒ 只有 system 一组，随包 phrases/ 不再枚举
    write(&user.join("system.phrases.toml"), "");
    assert_eq!(
        builtin_group_files(Some(&data)),
        vec![("system".to_string(), user.join("system.phrases.toml"))]
    );
    let _ = std::fs::remove_dir_all(&root);
}
