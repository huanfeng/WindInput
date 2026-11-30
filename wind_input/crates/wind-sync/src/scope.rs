//! 同步范围：用户目录默认全同步，由分类表排除本机项（数据/资源/设置/排除）。

use serde::{Deserialize, Serialize};

/// 设备类别：决定平台相关文件（配置、主题、兼容）在远端的命名空间。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DeviceClass {
    #[default]
    Desktop,
    Mobile,
}

impl DeviceClass {
    /// 远端路径前缀（也是 `parse` 接受的名字）。
    pub fn as_str(self) -> &'static str {
        match self {
            DeviceClass::Desktop => "desktop",
            DeviceClass::Mobile => "mobile",
        }
    }

    pub fn parse(s: &str) -> Option<DeviceClass> {
        match s {
            "desktop" => Some(DeviceClass::Desktop),
            "mobile" => Some(DeviceClass::Mobile),
            _ => None,
        }
    }
}

/// 文件在远端的归属：数据各设备共享，主题按设备类别，设置按设备组。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Shared,
    PerClass,
    Setting,
}

pub fn kind(local: &str) -> Kind {
    let segs: Vec<&str> = local.split('/').collect();
    match segs.as_slice() {
        ["config.toml"]
        | ["compat.toml"]
        | ["wind_setting.toml"]
        | ["wind_setting_hide.toml"]
        | ["schema_overrides", ..] => Kind::Setting,
        ["data", schema, "dicts.toml"] if *schema != "charsets" => Kind::Setting,
        // 移动端独有目录：根下文件是设置，子目录是资源
        ["mobile", _] => Kind::Setting,
        ["themes", ..] | ["extensions", ..] | ["mobile", _, ..] => Kind::PerClass,
        _ => Kind::Shared,
    }
}

/// 路径的分类：数据与资源默认同步，设置按组同步，排除项只留本机。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Class {
    Data,
    Resource,
    Setting,
    Excluded,
}

pub fn classify(local: &str) -> Class {
    let segs: Vec<&str> = local.split('/').collect();
    let last = segs.last().copied().unwrap_or("");
    if segs.iter().any(|s| s.starts_with('.'))
        || last.ends_with(".tmp")
        || last.contains(".bak-")
        || last.contains(".conflict-")
        || last.ends_with(".sys_hash")
        || [".redb", ".db", ".wjl", ".sealed", ".legacy", ".lock"]
            .iter()
            .any(|x| last.ends_with(x))
    {
        return Class::Excluded;
    }
    match segs.as_slice() {
        ["meta.toml", ..] | ["screenshots", ..] | ["charsets", ..] => return Class::Excluded,
        // 本机根顶层的零散文件：macOS 上同样落在用户目录里
        ["user_config.seen"] | ["datadir.conf"] => return Class::Excluded,
        // 用户库的引擎运行时状态：移动端（及取不到本机状态目录时）落在用户目录里 redb 旁的派生目录
        ["userdata.redb.state", ..] => return Class::Excluded,
        // 本机目录的子目录与安装目录：macOS 上用户目录与本机目录是同一个，它们会混进来
        ["service" | "state" | "logs" | "cache", ..] => return Class::Excluded,
        // 与远端命名空间前缀同名：能上传却映射不回来（`mobile/` 是移动端独有目录，经类别前缀映射）
        ["desktop" | "groups", ..] => return Class::Excluded,
        ["data", "stats", ..] => return Class::Excluded,
        ["data", ..]
            if matches!(
                last,
                "temp.dict.yaml"
                    | "freq.table.yaml"
                    | "assoc.table.yaml"
                    | "draft.dict.yaml"
                    | "completion.table.yaml"
            ) =>
        {
            return Class::Excluded;
        }
        _ => {}
    }
    if kind(local) == Kind::Setting {
        return Class::Setting;
    }
    // 扩展整目录同步：扩展在自身 `extensions/<id>/` 下写的运行期文件也会被同步（已知行为）
    match segs.as_slice() {
        ["schemas", ..]
        | ["themes", ..]
        | ["extensions", ..]
        | ["mobile", ..]
        | ["system.softkeyboard.toml"] => Class::Resource,
        _ => Class::Data,
    }
}

/// 体量大、允许整类退出同步的资源类别（开关见 `wind_sync_ipc::SyncContent`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Resource {
    Themes,
    Extensions,
    Schemas,
}

/// 本机路径所属的资源类别；不属于这三类返回 `None`。
pub fn resource_of(local: &str) -> Option<Resource> {
    match local.split('/').collect::<Vec<_>>().as_slice() {
        ["themes", ..] | ["mobile", "skins", ..] => Some(Resource::Themes),
        ["extensions", ..] => Some(Resource::Extensions),
        ["schemas", ..] => Some(Resource::Schemas),
        _ => None,
    }
}

/// 远端逻辑路径所属的资源类别（先去掉设备类别前缀）。
pub fn resource_of_remote(remote: &str) -> Option<Resource> {
    let rest = match remote.split_once('/') {
        Some((head, rest)) if DeviceClass::parse(head).is_some() => rest,
        _ => remote,
    };
    resource_of(rest)
}

/// 本机所在的远端命名空间：类别（主题）与设备组（设置）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Namespace {
    pub class: DeviceClass,
    pub group: String,
}

impl Namespace {
    pub fn new(class: DeviceClass, group: impl Into<String>) -> Self {
        Namespace {
            class,
            group: group.into(),
        }
    }
}

/// 本机路径 → 远端逻辑路径：设置带 `groups/<组>/`，主题带类别前缀，数据原样。
pub fn to_remote(local: &str, ns: &Namespace) -> String {
    match kind(local) {
        Kind::Setting => format!("groups/{}/{local}", ns.group),
        Kind::PerClass => format!("{}/{local}", ns.class.as_str()),
        Kind::Shared => local.to_string(),
    }
}

/// 本机路径是否属于该类别设备：`mobile/` 只属于移动设备（桌面与手机即便同名组也不收、不传）。
fn belongs_to_class(local: &str, class: DeviceClass) -> bool {
    class == DeviceClass::Mobile || !local.starts_with("mobile/")
}

/// 远端逻辑路径 → 本机路径。别组的设置、别类别的主题、带前缀的数据、无前缀的设置/主题、
/// 非移动设备的 `mobile/` 返回 `None`。
pub fn to_local(remote: &str, ns: &Namespace) -> Option<String> {
    to_local_any_class(remote, ns).filter(|l| belongs_to_class(l, ns.class))
}

fn to_local_any_class(remote: &str, ns: &Namespace) -> Option<String> {
    if let Some((head, rest)) = remote.split_once('/') {
        if head == "groups" {
            let (group, local) = rest.split_once('/')?;
            return (group == ns.group && kind(local) == Kind::Setting).then(|| local.to_string());
        }
        if let Some(c) = DeviceClass::parse(head) {
            return (c == ns.class && kind(rest) == Kind::PerClass).then(|| rest.to_string());
        }
    }
    (kind(remote) == Kind::Shared).then(|| remote.to_string())
}

/// 远端逻辑路径是否属于本机命名空间且在同步范围内。
pub fn in_scope_remote(remote: &str, ns: &Namespace) -> bool {
    to_local(remote, ns).is_some_and(|l| in_scope(&l))
}

/// 远端逻辑路径是否是该组的设置文件。
pub fn is_group_setting(remote: &str, group: &str) -> bool {
    remote
        .strip_prefix("groups/")
        .and_then(|r| r.split_once('/'))
        .is_some_and(|(g, local)| g == group && kind(local) == Kind::Setting)
}

/// `path` 为用户目录下以 `/` 分隔的相对路径；合法且不属于排除项才同步。
pub fn in_scope(path: &str) -> bool {
    if path.is_empty()
        || path.starts_with('/')
        || path.contains('\\')
        || path
            .split('/')
            .any(|s| s.is_empty() || s == "." || s == "..")
    {
        return false;
    }
    classify(path) != Class::Excluded
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ns(class: &str, group: &str) -> Namespace {
        Namespace::new(DeviceClass::parse(class).unwrap(), group)
    }

    #[test]
    fn resource_categories_cover_local_and_remote_paths() {
        assert_eq!(resource_of("themes/a/t.toml"), Some(Resource::Themes));
        assert_eq!(resource_of("mobile/skins/x/s.toml"), Some(Resource::Themes));
        assert_eq!(resource_of("mobile/keyboard.toml"), None);
        assert_eq!(
            resource_of("extensions/k/extension.toml"),
            Some(Resource::Extensions)
        );
        assert_eq!(
            resource_of("schemas/wubi86.schema.yaml"),
            Some(Resource::Schemas)
        );
        assert_eq!(resource_of("data/wubi86/user.dict.yaml"), None);
        assert_eq!(
            resource_of_remote("desktop/themes/a/t.toml"),
            Some(Resource::Themes)
        );
        assert_eq!(
            resource_of_remote("mobile/mobile/skins/x/s.toml"),
            Some(Resource::Themes)
        );
        assert_eq!(
            resource_of_remote("desktop/extensions/k/e.toml"),
            Some(Resource::Extensions)
        );
        assert_eq!(
            resource_of_remote("schemas/a.yaml"),
            Some(Resource::Schemas)
        );
        assert_eq!(resource_of_remote("groups/g/config.toml"), None);
    }

    #[test]
    fn remote_mapping_namespaces_by_kind() {
        let home = ns("desktop", "home");
        assert_eq!(to_remote("config.toml", &home), "groups/home/config.toml");
        assert_eq!(
            to_remote("data/wubi86/dicts.toml", &home),
            "groups/home/data/wubi86/dicts.toml"
        );
        assert_eq!(
            to_remote("themes/a/t.toml", &home),
            "desktop/themes/a/t.toml"
        );
        assert_eq!(
            to_remote("data/wubi86/user.dict.yaml", &home),
            "data/wubi86/user.dict.yaml"
        );
        assert_eq!(
            to_remote("data/charsets/dicts.toml", &home),
            "data/charsets/dicts.toml"
        );
        assert_eq!(
            to_local("groups/home/config.toml", &home).as_deref(),
            Some("config.toml")
        );
        assert_eq!(to_local("groups/office/config.toml", &home), None);
        assert_eq!(
            to_local("groups/home/data/wubi86/user.dict.yaml", &home),
            None,
            "数据不允许带组前缀"
        );
        assert_eq!(to_local("config.toml", &home), None, "无前缀的设置忽略");
        assert_eq!(
            to_local("desktop/themes/a", &home).as_deref(),
            Some("themes/a")
        );
        assert_eq!(to_local("mobile/themes/a", &home), None);
        assert_eq!(to_local("desktop/data/x", &home), None, "数据不带类别前缀");
        assert_eq!(to_local("data/x", &home).as_deref(), Some("data/x"));
        let phone = ns("mobile", "p1");
        assert_eq!(
            to_remote("mobile/keyboard.toml", &phone),
            "groups/p1/mobile/keyboard.toml"
        );
        assert_eq!(
            to_remote("mobile/skins/a/skin.toml", &phone),
            "mobile/mobile/skins/a/skin.toml"
        );
        assert_eq!(
            to_local("groups/p1/mobile/keyboard.toml", &phone).as_deref(),
            Some("mobile/keyboard.toml")
        );
        assert_eq!(
            to_local("mobile/mobile/skins/a/skin.toml", &phone).as_deref(),
            Some("mobile/skins/a/skin.toml")
        );
        assert_eq!(to_local("groups/p2/mobile/keyboard.toml", &phone), None);
        assert_eq!(to_local("mobile/mobile/skins/a/skin.toml", &home), None);
        assert_eq!(
            to_local("mobile/keyboard.toml", &phone),
            None,
            "设置不带类别前缀"
        );
        // 桌面与手机同名组：桌面既不收也不传 mobile/
        let pc = ns("desktop", "p1");
        assert_eq!(to_local("groups/p1/mobile/keyboard.toml", &pc), None);
        assert!(!in_scope_remote(
            &to_remote("mobile/keyboard.toml", &pc),
            &pc
        ));
        assert!(!in_scope_remote(
            &to_remote("mobile/skins/a/skin.toml", &pc),
            &pc
        ));
        assert_eq!(to_local("desktop/mobile/skins/a/skin.toml", &pc), None);
        assert!(in_scope_remote("groups/home/config.toml", &home));
        assert!(!in_scope_remote("groups/office/config.toml", &home));
        assert!(!in_scope_remote("../config.toml", &home));
        assert!(!in_scope_remote("groups/home/../config.toml", &home));
    }

    #[test]
    fn group_setting_detection() {
        assert!(is_group_setting("groups/home/config.toml", "home"));
        assert!(!is_group_setting("groups/home/config.toml", "office"));
        assert!(!is_group_setting(
            "groups/home/data/x/user.dict.yaml",
            "home"
        ));
        assert!(!is_group_setting("config.toml", "home"));
    }

    #[test]
    fn included() {
        for p in [
            "config.toml",
            "compat.toml",
            "schemas/pinyin.schema.yaml",
            "themes/a/theme.json",
            "data/phrases.dict.yaml",
            "data/quick_format.toml",
            "data/common_chars.yaml",
            "data/charsets/gbk.txt",
            "data/pinyin/user.dict.yaml",
            "data/pinyin/dicts.toml",
            "emoji/a.txt",
            "other.txt",
            "wind_setting.toml",
        ] {
            assert!(in_scope(p), "{p}");
        }
    }

    #[test]
    fn excluded() {
        for p in [
            "meta.toml",
            "data/.backup/x.yaml",
            "data/phrases.sys_hash",
            "data/pinyin/temp.dict.yaml",
            "data/stats/a.toml",
            "data/stats/devices/x/2026-11.toml",
            "service/wind_input",
            "state/sync/state.json",
            "logs/service.log",
            "cache/pinyin.wdat",
            "user_config.seen",
            "datadir.conf",
            "userdata.redb.state/journal/state",
            "userdata.redb.state/pinyin/freq.meta",
            "schemas/.x.tmp",
            "themes/a.tmp",
            "config.conflict-a-2026-11-24.toml",
            "../config.toml",
            "/config.toml",
            "data//phrases.dict.yaml",
            "a\\b",
        ] {
            assert!(!in_scope(p), "{p}");
        }
    }

    #[test]
    fn kind_covers_settings_and_per_class() {
        assert_eq!(kind("schema_overrides/x.toml"), Kind::Setting);
        assert_eq!(kind("wind_setting.toml"), Kind::Setting);
        assert_eq!(kind("wind_setting_hide.toml"), Kind::Setting);
        assert_eq!(kind("extensions/k/a"), Kind::PerClass);
        assert_eq!(kind("themes/a"), Kind::PerClass);
        assert_eq!(kind("emoji/a.txt"), Kind::Shared);
        assert_eq!(kind("mobile/keyboard.toml"), Kind::Setting);
        assert_eq!(kind("mobile/skins/a/skin.toml"), Kind::PerClass);
        assert_eq!(kind("mobile/icons/a.svg"), Kind::PerClass);
    }

    #[test]
    fn mobile_dir_files_are_settings_and_subdirs_resources() {
        assert_eq!(classify("mobile/keyboard.toml"), Class::Setting);
        assert_eq!(classify("mobile/skin_prefs.toml"), Class::Setting);
        assert_eq!(classify("mobile/layouts/t9.toml"), Class::Resource);
        assert_eq!(classify("mobile/skins/a/skin.toml"), Class::Resource);
        assert_eq!(classify("mobile/keymap_editor.toml.tmp"), Class::Excluded);
        assert_eq!(classify("desktop/x"), Class::Excluded);
        assert_eq!(classify("groups/x"), Class::Excluded);
    }
}
