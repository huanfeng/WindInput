//! 用户目录分类守卫：新增用户目录文件时在此登记分类。

use wind_sync::scope::{Class, classify, in_scope};

#[test]
fn every_known_layout_entry_is_classified() {
    let table: &[(Class, &[&str])] = &[
        (
            Class::Setting,
            &[
                "config.toml",
                "compat.toml",
                "schema_overrides/wubi86.toml",
                "data/pinyin/dicts.toml",
                "wind_setting.toml",
                "wind_setting_hide.toml",
                // Android 用户目录 mobile/ 根下的文件
                "mobile/keyboard.toml",
                "mobile/keymap.toml",
                "mobile/keymap_editor.toml",
                "mobile/skin_prefs.toml",
            ],
        ),
        (
            Class::Resource,
            &[
                "schemas/wubi86.schema.toml",
                "schemas/comments/test.dict.yaml",
                "themes/a/theme.toml",
                "extensions/keysound/extension.toml",
                "extensions/keysound/keysound.exe",
                "system.softkeyboard.toml",
                // Android 用户目录 mobile/ 下的子目录
                "mobile/skins/ink/skin.toml",
                "mobile/skins/ink/bg.png",
                "mobile/layouts/t9.toml",
                "mobile/icons/enter.svg",
            ],
        ),
        (
            Class::Data,
            &[
                "data/pinyin/user.dict.yaml",
                "data/pinyin/shadow.dict.yaml",
                "data/pinyin/dicts/x.dict.yaml",
                "data/phrases.dict.yaml",
                "data/quick_format.toml",
                "data/pinyin_misread.yaml",
                "data/charsets/common_han.yaml",
                "emoji/a.txt",
            ],
        ),
        (
            Class::Excluded,
            &[
                "meta.toml",
                "desktop/x",
                "groups/x",
                // Android 用户目录：标记文件、写入中的临时文件、旧版留在用户目录的引擎运行时状态
                ".migrated_from_private",
                "mobile/keymap_editor.toml.tmp",
                "mobile/skins/ink/.skin.toml.tmp",
                "userdata.redb.state/device.toml",
                "userdata.redb.state/lock",
                "userdata.redb.state/journal/state",
                "userdata.redb.state/pinyin/freq.meta",
                "screenshots/a.png",
                "charsets/pinyin.toml",
                "data/.backup/x",
                "data/phrases.sys_hash",
                "data/pinyin/temp.dict.yaml",
                "data/pinyin/freq.table.yaml",
                "data/toli/assoc.table.yaml",
                "data/toli/draft.dict.yaml",
                "data/stats/2026-11.toml",
                "data/completion.table.yaml",
                "schemas/kf.schema.toml.bak-overlay",
                "config.conflict-a-2026-11-24.toml",
                "themes/a/x.tmp",
                "data/user_data.db",
                "data/pinyin/freq.redb",
                "data/pinyin/temp.wjl",
                "data/pinyin/assoc.db",
                "data/x.wjl.sealed",
                "data/user_data.legacy",
                "data/lock.lock",
            ],
        ),
    ];
    for (want, paths) in table {
        for p in *paths {
            assert_eq!(classify(p), *want, "{p}");
            assert_eq!(in_scope(p), *want != Class::Excluded, "{p}");
        }
    }
}
