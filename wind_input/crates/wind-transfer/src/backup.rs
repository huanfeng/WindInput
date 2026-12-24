//! 整机备份：config、compat 兼容规则、逐表用户数据（文本）、
//! 用户方案/方案覆盖层/主题目录、可选 state，
//! 组合 bundle/merge/store 导出原语打成 kind=backup 的自描述 zip。
//!
//! 没有专门导出形态的文件一律原样进包（[`RAW_FILE`]）：`data/` 下由 `wind_store::raw_files` 划分，
//! 用户目录其余位置默认全收、只排除本机项（[`user_file_section`]），新增文件不必在这里登记。
use crate::bundle::{BundleKind, BundleWriter, Manifest};
use std::path::{Path, PathBuf};
use wind_store::store::Store;

/// 原样进包的文件条目：`data/<相对数据目录>` 或 `user/<相对用户目录>`。
pub const RAW_FILE: &str = "user_file";
/// 对系统短语的修改（启停、位置、权重）。
const SYSTEM_PHRASE_EDITS: &str = "phrase_system";
/// 同步配置（可能含存储密码与同步密钥）。本 crate 只负责带进带出，导出与导入由持有同步进程的一方做，
/// 故不在 [`SECTIONS`] 里，还原与恢复默认都略过它。
const SYNC_CONFIG: &str = "sync";
const SYNC_CONFIG_PATH: &str = "sync/config.json";
const DATA_PREFIX: &str = "data/";
const USER_PREFIX: &str = "user/";

/// 全部还原段（[`section_of`] 的值域）。
pub const SECTIONS: &[&str] = &[
    "config",
    "dict",
    "temp",
    "freq",
    "shadow",
    "phrase",
    "common_chars",
    "quick_format",
    "charset",
    "completion",
    "schemas",
    "themes",
    "extensions",
    "state",
    "stats",
];

pub struct BackupOptions<'a> {
    pub include_stats: bool,
    pub include_state: bool,
    pub sync: Option<SyncConfig<'a>>,
}

/// 随备份带上的同步配置，内容对本 crate 不透明。
#[derive(Clone, Copy)]
pub struct SyncConfig<'a> {
    pub data: &'a [u8],
    /// 机密是否用口令加密过（写进清单，还原前据此问口令）。
    pub encrypted: bool,
}

pub struct BackupSources<'a> {
    pub user_config_file: Option<&'a Path>,
    /// 用户层应用兼容规则（`{user_config_dir}/compat.toml`，右键菜单管理）。
    pub compat_file: Option<&'a Path>,
    pub user_schemas_dir: Option<&'a Path>,
    /// 方案配置覆盖层目录（`{user_config_dir}/schema_overrides/<id>.toml`），
    /// 与 `user_schemas_dir`（方案文件本体）是不同目录，须分别打包。
    pub user_schema_overrides_dir: Option<&'a Path>,
    pub user_themes_dir: Option<&'a Path>,
    pub state_file: Option<&'a Path>,
    /// 用户目录：上面各项之外的文件从这里原样收。
    pub user_dir: Option<&'a Path>,
    /// 恰好落在用户目录里、但不属于用户数据的目录（程序目录、本机目录）。
    pub skip_dirs: &'a [PathBuf],
}

pub struct BackupResult {
    pub path: PathBuf,
    pub entries: Vec<String>,
}

/// 递归收集目录下全部文件的 (zip条目名, 绝对路径)；条目名 = prefix + 目录相对路径（`/`分隔）。
fn walk_dir(dir: &Path, prefix: &str) -> anyhow::Result<Vec<(String, PathBuf)>> {
    debug_assert!(prefix.ends_with('/'), "prefix 须带尾斜杠(如 schemas/)");
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for entry in std::fs::read_dir(&d)? {
            let entry = entry?;
            let p = entry.path();
            if p.is_dir() {
                stack.push(p);
            } else if p.is_file() {
                let rel = p
                    .strip_prefix(dir)
                    .map_err(|e| anyhow::anyhow!("{e}"))?
                    .to_string_lossy()
                    .replace('\\', "/");
                out.push((format!("{prefix}{rel}"), p));
            }
        }
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(out)
}

/// 用户目录下的文件（相对路径、`/` 分隔）原样进包时所属的还原段；另有专门条目的、只属于本机的为 `None`。
fn user_file_section(rel: &str) -> Option<&'static str> {
    if wind_utils::user_files::is_local_only(rel) {
        return None;
    }
    match rel.split('/').collect::<Vec<_>>().as_slice() {
        ["config.toml" | "compat.toml"]
        | ["data" | "schemas" | "schema_overrides" | "themes", ..] => None,
        // 旧版设置与本机界面状态
        ["config.yaml" | "state.yaml" | "state.toml" | "wind_setting_state.toml"] => None,
        // 存在用户目录里的旧备份包
        [f] if f.ends_with(".zip") => None,
        ["extensions", ..] => Some("extensions"),
        // 移动端：皮肤 / 布局等在子目录，根下是设置
        ["mobile", _, _, ..] => Some("themes"),
        _ => Some("config"),
    }
}

/// 用户目录下归 [`user_file_section`] 管的文件。
fn walk_user_dir(dir: &Path, skip: &[PathBuf]) -> Vec<(String, PathBuf)> {
    fn walk(dir: &Path, rel: &str, skip: &[PathBuf], v: &mut Vec<(String, PathBuf)>) {
        for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let Some(name) = e.file_name().to_str().map(str::to_string) else {
                continue;
            };
            let child = if rel.is_empty() {
                name
            } else {
                format!("{rel}/{name}")
            };
            let Ok(ft) = e.file_type() else { continue };
            // 不跟符号链接；只属于本机的目录（日志、缓存）不进去
            if ft.is_dir()
                && !wind_utils::user_files::is_local_only(&child)
                && !skip.contains(&e.path())
            {
                walk(&e.path(), &child, skip, v);
            } else if ft.is_file() && user_file_section(&child).is_some() {
                v.push((child, e.path()));
            }
        }
    }
    let mut v = Vec::new();
    walk(dir, "", skip, &mut v);
    v.sort_by(|a, b| a.0.cmp(&b.0));
    v
}

#[cfg(unix)]
fn is_executable(p: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(p).is_ok_and(|m| m.permissions().mode() & 0o111 != 0)
}

#[cfg(not(unix))]
fn is_executable(_: &Path) -> bool {
    false
}

#[cfg(unix)]
fn set_executable(p: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o755))
}

#[cfg(not(unix))]
fn set_executable(_: &Path) -> std::io::Result<()> {
    Ok(())
}

#[cfg(unix)]
fn restrict_to_owner(p: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o600))
}

#[cfg(not(unix))]
fn restrict_to_owner(_: &Path) -> std::io::Result<()> {
    Ok(())
}

/// 创建整机备份。schema 清单取 `store.list_data_schemas()`（覆盖有数据但未启用的方案）。
/// 先写旁边的临时文件、成功后再换名：中途失败不留半个包，也不毁掉同名的旧备份。
pub fn create_backup(
    store: &Store,
    src: &BackupSources,
    out_path: &Path,
    app_version: &str,
    platform: &str,
    created_at: &str,
    opts: &BackupOptions,
) -> anyhow::Result<BackupResult> {
    let mut name = out_path.file_name().unwrap_or_default().to_os_string();
    name.push(".tmp");
    let tmp = out_path.with_file_name(name);
    let manifest = Manifest::new(BundleKind::Backup, app_version, platform, created_at);
    let w = BundleWriter::new(&tmp, manifest)?;
    let r = match opts.sync {
        // 包里有机密：写内容之前先收紧到只有本人可读
        Some(_) => restrict_to_owner(&tmp).map_err(anyhow::Error::from),
        None => Ok(()),
    }
    .and_then(|()| write_backup(store, src, &[out_path, &tmp], w, opts))
    .and_then(|entries| {
        std::fs::rename(&tmp, out_path)?;
        Ok(BackupResult {
            path: out_path.to_path_buf(),
            entries,
        })
    });
    if r.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    r
}

/// `own`：备份包自己（成品与临时文件），存在被收的目录里时不把自己打进去。
fn write_backup(
    store: &Store,
    src: &BackupSources,
    own: &[&Path],
    mut w: BundleWriter,
    opts: &BackupOptions,
) -> anyhow::Result<Vec<String>> {
    let created_at = w.created_at().to_string();
    let created_at = created_at.as_str();
    let not_own = |p: &Path| !own.contains(&p);
    let mut entries = Vec::new();
    let mut add = |w: &mut BundleWriter,
                   name: String,
                   data: &[u8],
                   ty: &str,
                   meta: serde_json::Value|
     -> anyhow::Result<()> {
        w.add_bytes_with(&name, data, ty, meta)?;
        entries.push(name);
        Ok(())
    };

    // 文件域：config / state
    if let Some(cfg) = src.user_config_file
        && cfg.is_file()
    {
        add(
            &mut w,
            "config/config.toml".into(),
            &std::fs::read(cfg)?,
            "config",
            serde_json::Value::Null,
        )?;
    }
    if let Some(compat) = src.compat_file
        && compat.is_file()
    {
        add(
            &mut w,
            "config/compat.toml".into(),
            &std::fs::read(compat)?,
            "compat",
            serde_json::Value::Null,
        )?;
    }
    if opts.include_state
        && let Some(st) = src.state_file
        && st.is_file()
    {
        add(
            &mut w,
            "state/state.toml".into(),
            &std::fs::read(st)?,
            "state",
            serde_json::Value::Null,
        )?;
    }

    if let Some(sync) = &opts.sync {
        add(
            &mut w,
            SYNC_CONFIG_PATH.into(),
            sync.data,
            SYNC_CONFIG,
            serde_json::json!({ "encrypted": sync.encrypted }),
        )?;
    }

    // 数据域：逐 schema 四表 + 全局 phrases
    let schemas = store.list_data_schemas()?;
    for sc in &schemas {
        let meta = serde_json::json!({ "schema": sc });
        let words = store.export_user_words_wdict(sc, created_at)?;
        add(
            &mut w,
            format!("userdata/user_words/{sc}.wdict"),
            words.as_bytes(),
            "dict",
            meta.clone(),
        )?;
        let temp = store.export_temp_words_wdict(sc, created_at)?;
        add(
            &mut w,
            format!("userdata/temp_words/{sc}.wdict"),
            temp.as_bytes(),
            "temp",
            meta.clone(),
        )?;
        let freq = store.export_freq_jsonl(sc)?;
        add(
            &mut w,
            format!("userdata/freq/{sc}.jsonl"),
            freq.as_bytes(),
            "freq",
            meta.clone(),
        )?;
        // 联想历史（t185 方案 B）归「freq」段（见 `section_of`）：同是「用出来的」使用数据，
        // 设置端的备份段落不必多一项。
        let assoc = store.export_assoc_history_jsonl(sc)?;
        if !assoc.is_empty() {
            add(
                &mut w,
                format!("userdata/assoc_history/{sc}.jsonl"),
                assoc.as_bytes(),
                "assoc_history",
                meta.clone(),
            )?;
        }
        let shadow = store.export_shadow_jsonl(sc)?;
        add(
            &mut w,
            format!("userdata/shadow/{sc}.jsonl"),
            shadow.as_bytes(),
            "shadow",
            meta,
        )?;
    }
    let phrases = store.export_user_phrases_wdict(created_at)?;
    add(
        &mut w,
        "userdata/phrases.wdict".into(),
        phrases.as_bytes(),
        "phrase",
        serde_json::Value::Null,
    )?;
    let edits = store.export_system_phrase_edits_wdict(created_at)?;
    add(
        &mut w,
        "userdata/system_phrases.wdict".into(),
        edits.as_bytes(),
        SYSTEM_PHRASE_EDITS,
        serde_json::Value::Null,
    )?;
    // 常用字表的用户覆盖：键不带方案，故与 phrases 一样是全局段，不进上面的逐 schema 循环。
    // 这是用户在候选上一个个点出来的数据，不备份就意味着换机重来一遍。
    let common_chars = store.export_common_chars_jsonl()?;
    add(
        &mut w,
        "userdata/common_chars.jsonl".into(),
        common_chars.as_bytes(),
        "common_chars",
        serde_json::Value::Null,
    )?;

    // 快捷格式调整（调序 / 停用 / 自定义条目）：全局段。包内是 yaml 序列化，与 data/ 下的 toml 真源不同。
    let quick = store.export_quick_format_yaml()?;
    if !quick.is_empty() {
        add(
            &mut w,
            "userdata/quick_format.yaml".into(),
            quick.as_bytes(),
            "quick_format",
            serde_json::Value::Null,
        )?;
    }

    // 补全学习数据（邮箱后缀词频 + 网址历史）：同样是键不带方案的全局段。
    // 一个文件装两类（jsonl 每行自带 kind）。
    let completions = store.export_completions_jsonl()?;
    add(
        &mut w,
        "userdata/completions.jsonl".into(),
        completions.as_bytes(),
        "completion",
        serde_json::Value::Null,
    )?;

    if opts.include_stats {
        let stats = store.export_stats_jsonl()?;
        add(
            &mut w,
            "userdata/stats.jsonl".into(),
            stats.as_bytes(),
            "stats",
            serde_json::Value::Null,
        )?;
        let meta = store.get_stats_meta()?;
        add(
            &mut w,
            "userdata/stats_meta.json".into(),
            serde_json::to_vec(&meta)?.as_slice(),
            "stats_meta",
            serde_json::Value::Null,
        )?;
    }

    // 文件域：用户方案 / 方案覆盖层 / 主题整目录
    if let Some(dir) = src.user_schemas_dir
        && dir.is_dir()
    {
        for (name, path) in walk_dir(dir, "schemas/")? {
            if !not_own(&path) {
                continue;
            }
            let data = std::fs::read(&path)?;
            add(&mut w, name, &data, "schema_file", serde_json::Value::Null)?;
        }
    }
    if let Some(dir) = src.user_schema_overrides_dir
        && dir.is_dir()
    {
        for (name, path) in walk_dir(dir, "schema_overrides/")? {
            if !not_own(&path) {
                continue;
            }
            let data = std::fs::read(&path)?;
            add(
                &mut w,
                name,
                &data,
                "schema_override_file",
                serde_json::Value::Null,
            )?;
        }
    }
    if let Some(dir) = src.user_themes_dir
        && dir.is_dir()
    {
        for (name, path) in walk_dir(dir, "themes/")? {
            if !not_own(&path) {
                continue;
            }
            let data = std::fs::read(&path)?;
            add(&mut w, name, &data, "theme_file", serde_json::Value::Null)?;
        }
    }
    // 字符类的用户层：与 common_chars 一样是全局段（键不带方案）。value 就是 yaml 文本，
    // 原样进包——用户解开包就能读，也能直接拿去设置页「从文件加载」。
    //
    // ⚠️ 进包的是**稀疏 diff**（只含用户改过的），不是完整视图：还原到升过版的默认表上，
    // 完整视图会把默认新加的字全记成「用户移除」。
    for (key, text) in store.list_charset_docs()? {
        add(
            &mut w,
            format!("charsets/{key}.yaml"),
            text.as_bytes(),
            "charset",
            serde_json::Value::Null,
        )?;
    }

    // 其余文件原样进包
    for rel in store.raw_files() {
        let data = std::fs::read(store.user_text_dir().join(&rel))?;
        add(
            &mut w,
            format!("{DATA_PREFIX}{rel}"),
            &data,
            RAW_FILE,
            serde_json::Value::Null,
        )?;
    }
    if let Some(dir) = src.user_dir
        && dir.is_dir()
    {
        let mut skip = src.skip_dirs.to_vec();
        skip.push(store.user_text_dir().to_path_buf()); // 已由上面的 `raw_files` 收
        for (rel, path) in walk_user_dir(dir, &skip) {
            if !not_own(&path) {
                continue;
            }
            // 运行中的程序可能正占着某个文件：读不了的跳过，不让整个备份失败
            let Ok(data) = std::fs::read(&path) else {
                continue;
            };
            let meta = if is_executable(&path) {
                serde_json::json!({ "exec": true })
            } else {
                serde_json::Value::Null
            };
            add(&mut w, format!("{USER_PREFIX}{rel}"), &data, RAW_FILE, meta)?;
        }
    }

    w.finish()?;
    Ok(entries)
}

pub struct RestoreTargets<'a> {
    pub user_config_file: Option<&'a Path>,
    pub compat_file: Option<&'a Path>,
    pub user_schemas_dir: Option<&'a Path>,
    pub user_schema_overrides_dir: Option<&'a Path>,
    pub user_themes_dir: Option<&'a Path>,
    pub state_file: Option<&'a Path>,
    pub user_dir: Option<&'a Path>,
}

pub struct RestoreResult {
    pub restored: Vec<String>,
    pub conflicts: Vec<String>,
    pub schemas_touched: Vec<String>,
}

/// 条目 → 还原段（按段勾选还原、备份摘要都用它）。
pub fn section_of<'a>(ty: &'a str, path: &str) -> &'a str {
    match ty {
        "schema_file" | "schema_override_file" => "schemas",
        "theme_file" => "themes",
        "stats_meta" => "stats",
        "compat" => "config",
        "assoc_history" => "freq",
        SYSTEM_PHRASE_EDITS => "phrase",
        // 旧包里用户分库的两种条目
        "user_dict_file" | "user_dicts_meta" => "dict",
        RAW_FILE => {
            if let Some(rel) = path.strip_prefix(USER_PREFIX) {
                user_file_section(rel).unwrap_or("config")
            } else {
                path.strip_prefix(DATA_PREFIX)
                    .and_then(|r| wind_store::raw_files::raw_section(Path::new(""), r))
                    .unwrap_or("dict")
            }
        }
        other => other,
    }
}

/// 备份包里的同步配置；没带则为 `None`。
pub fn read_sync_config(package: &Path) -> anyhow::Result<Option<Vec<u8>>> {
    let m = crate::bundle::read_manifest(package)?;
    if !m.contents.iter().any(|e| e.r#type == SYNC_CONFIG) {
        return Ok(None);
    }
    crate::bundle::BundleReader::open(package)?
        .entry(SYNC_CONFIG_PATH)
        .map(Some)
}

/// 各还原段的条目数。
pub fn section_counts(m: &Manifest) -> std::collections::BTreeMap<String, usize> {
    let mut out = std::collections::BTreeMap::new();
    for e in &m.contents {
        *out.entry(section_of(&e.r#type, &e.path).to_string())
            .or_default() += 1;
    }
    out
}

/// 原样文件条目的落点。包来自外部：路径要过与创建时相同的划分，否则能借它改写别的文件。
fn raw_target(path: &str, store: &Store, user_dir: Option<&Path>) -> Option<PathBuf> {
    if path.starts_with(DATA_PREFIX) {
        let rel = crate::bundle::validate_entry_rel(path, DATA_PREFIX).ok()?;
        wind_store::raw_files::raw_section(store.user_text_dir(), &rel)?;
        Some(store.user_text_dir().join(rel))
    } else {
        let rel = crate::bundle::validate_entry_rel(path, USER_PREFIX).ok()?;
        user_file_section(&rel)?;
        Some(user_dir?.join(rel))
    }
}

/// 删掉文件；Windows 上运行中的程序删不掉但能改名，此时让路成隐藏文件。
fn remove_or_set_aside(target: &Path) -> std::io::Result<()> {
    if std::fs::remove_file(target).is_err() {
        let name = target.file_name().unwrap_or_default().to_string_lossy();
        std::fs::rename(target, target.with_file_name(format!(".{name}.old")))?;
    }
    Ok(())
}

/// 写单个文件（tmp+rename；Merge 已存在→false 表示冲突跳过；Replace 先删旧）。
fn write_file(
    target: &Path,
    bytes: &[u8],
    strategy: crate::merge::Strategy,
) -> anyhow::Result<bool> {
    if target.exists() && strategy == crate::merge::Strategy::Merge {
        return Ok(false);
    }
    if let Some(parent) = target.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let tmp = target.with_extension("windinput.tmp");
    std::fs::write(&tmp, bytes)?;
    // 还原的 schema_file 来自 `walk_dir(user_schemas_dir)`,同样囊括 sidecar `.wdat`
    // ——那种词库直接走 `wind_dict::reader_pool` 打开,运行中的引擎可能还攥着旧映射。
    // 与 `scheme::write_staged` 同一个理由,守卫圈住「先删后 rename」整段。
    let replacing = wind_dict::reader_pool::is_pooled(target)
        .then(|| wind_dict::reader_pool::replacing(target));
    let renamed = (|| {
        if target.exists() {
            remove_or_set_aside(target)?;
        }
        std::fs::rename(&tmp, target)
    })();
    drop(replacing);
    if renamed.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    renamed?;
    Ok(true)
}

/// 还原整机备份。sections=None 还原全部；数据域 Replace 先清对应表，文件域 Merge 跳过已存在。
pub fn restore_backup(
    package: &Path,
    store: &Store,
    targets: &RestoreTargets,
    strategy: crate::merge::Strategy,
    sections: Option<&[String]>,
) -> anyhow::Result<RestoreResult> {
    let manifest = crate::bundle::read_manifest(package)?;
    if manifest.kind != BundleKind::Backup {
        anyhow::bail!("不是整机备份(kind={:?})", manifest.kind);
    }
    let wanted = |ty: &str, path: &str| -> bool {
        match sections {
            None => true,
            Some(ss) => ss.iter().any(|s| s == section_of(ty, path)),
        }
    };
    let replace = strategy == crate::merge::Strategy::Replace;
    let mut restored = Vec::new();
    let mut conflicts = Vec::new();
    let mut schemas_touched: std::collections::BTreeSet<String> = Default::default();
    // Replace 的数据域清库只做一次（phrases/stats 全局；四表按 schema 首次遇到时清）。
    let mut cleared: std::collections::HashSet<String> = Default::default();

    // 登记文件排在源文件之后：合并时只补本次还原了源文件的那些条目
    let mut contents: Vec<_> = manifest
        .contents
        .iter()
        .filter(|e| wanted(&e.r#type, &e.path))
        .collect();
    let registry = |p: &str| {
        p.strip_prefix(DATA_PREFIX)
            .filter(|r| wind_store::raw_files::is_registry(r))
            .map(str::to_string)
    };
    contents.sort_by_key(|e| registry(&e.path).is_some());
    let mut reader = crate::bundle::BundleReader::open(package)?;
    for e in contents {
        let bytes = reader.entry(&e.path)?;
        let text = || String::from_utf8_lossy(&bytes).into_owned();
        let schema = e.meta.get("schema").and_then(|v| v.as_str()).unwrap_or("");
        // 正在外部编辑的文件不整写（编辑器还开着，写了会被它的保存盖掉）：记为冲突跳过
        let editing = match e.r#type.as_str() {
            "dict" if !schema.is_empty() => store.user_words_held(schema),
            "shadow" if !schema.is_empty() => store.is_editing(&store.shadow_path(schema)),
            "phrase" | SYSTEM_PHRASE_EDITS => store.is_editing(&store.phrases_path()),
            "common_chars" => store.is_editing(&store.common_chars_path()),
            "quick_format" => store.is_editing(&store.quick_format_path()),
            // 替换要先清空全部字符类：有一个在编辑就整段跳过，不清到一半
            "charset" => store
                .list_charset_docs()?
                .iter()
                .filter(|(k, _)| {
                    replace
                        || wind_config::charset_def::parse_doc(&text())
                            .is_ok_and(|d| d.def.key == *k)
                })
                .any(|(k, _)| store.charset_path(k).is_ok_and(|p| store.is_editing(&p))),
            RAW_FILE | "user_dict_file" | "user_dicts_meta" => {
                raw_target(&e.path, store, targets.user_dir).is_some_and(|p| store.is_editing(&p))
            }
            _ => false,
        };
        if editing {
            conflicts.push(e.path.clone());
            continue;
        }
        match e.r#type.as_str() {
            "config" => {
                if let Some(target) = targets.user_config_file {
                    if write_file(target, &bytes, strategy)? {
                        restored.push(e.path.clone());
                    } else {
                        conflicts.push(e.path.clone());
                    }
                }
            }
            "compat" => {
                if let Some(target) = targets.compat_file {
                    if write_file(target, &bytes, strategy)? {
                        restored.push(e.path.clone());
                    } else {
                        conflicts.push(e.path.clone());
                    }
                }
            }
            "state" => {
                if let Some(target) = targets.state_file {
                    if write_file(target, &bytes, strategy)? {
                        restored.push(e.path.clone());
                    } else {
                        conflicts.push(e.path.clone());
                    }
                }
            }
            "dict" if !schema.is_empty() => {
                if replace && cleared.insert(format!("dict:{schema}")) {
                    store.clear_user_words(schema)?;
                }
                store.import_user_words_wdict(schema, &text())?;
                schemas_touched.insert(schema.to_string());
                restored.push(e.path.clone());
            }
            "temp" if !schema.is_empty() => {
                if replace && cleared.insert(format!("temp:{schema}")) {
                    store.clear_temp_words(schema)?;
                }
                store.import_temp_words_wdict(schema, &text())?;
                schemas_touched.insert(schema.to_string());
                restored.push(e.path.clone());
            }
            "freq" if !schema.is_empty() => {
                if replace && cleared.insert(format!("freq:{schema}")) {
                    store.clear_freq(schema)?;
                }
                // 联想历史归「freq」段：替换词频时一并清掉，**备份里没有它的条目也清**
                // （旧备份不带 assoc_history）——否则还原后留着本机的旧历史，与 FREQ 不同源。
                // 与下面 `assoc_history` 臂共用去重键：谁先到谁清，后到的只导入不再清。
                if replace && cleared.insert(format!("assoc_history:{schema}")) {
                    store.clear_assoc_history(schema)?;
                }
                store.import_freq_jsonl(schema, &text())?;
                schemas_touched.insert(schema.to_string());
                restored.push(e.path.clone());
            }
            "assoc_history" if !schema.is_empty() => {
                if replace && cleared.insert(format!("assoc_history:{schema}")) {
                    store.clear_assoc_history(schema)?;
                }
                store.import_assoc_history_jsonl(schema, &text())?;
                schemas_touched.insert(schema.to_string());
                restored.push(e.path.clone());
            }
            "shadow" if !schema.is_empty() => {
                if replace && cleared.insert(format!("shadow:{schema}")) {
                    store.clear_shadow(schema)?;
                }
                store.import_shadow_jsonl(schema, &text())?;
                schemas_touched.insert(schema.to_string());
                restored.push(e.path.clone());
            }
            "phrase" => {
                if replace && cleared.insert("phrase".into()) {
                    store.reset_user_phrases()?;
                }
                store.import_user_phrases_wdict(&text())?;
                restored.push(e.path.clone());
            }
            SYSTEM_PHRASE_EDITS => {
                store.import_system_phrase_edits_wdict(&text(), replace)?;
                restored.push(e.path.clone());
            }
            "common_chars" => {
                if replace && cleared.insert("common_chars".into()) {
                    store.clear_common_char_overrides()?;
                }
                store.import_common_chars_jsonl(&text())?;
                restored.push(e.path.clone());
            }
            "quick_format" => {
                store.import_quick_format_yaml(&text(), replace)?;
                restored.push(e.path.clone());
            }
            "completion" => {
                if replace && cleared.insert("completion".into()) {
                    // 所有分区都清：备份包里的这一个文件装的就是全部类别，只清一部分会让
                    // 其余变成「本地残留 ∪ 包里内容」，那不是 Replace 的语义。
                    for kind in wind_store::completion::CompletionKind::ALL {
                        store.clear_completions(kind)?;
                    }
                }
                store.import_completions_jsonl(&text())?;
                restored.push(e.path.clone());
            }
            "stats" => {
                if replace && cleared.insert("stats".into()) {
                    store.clear_stats()?;
                }
                store.import_stats_jsonl(&text(), replace)?;
                restored.push(e.path.clone());
            }
            "stats_meta" => {
                if replace {
                    let meta: wind_store::stats::StatsMeta = serde_json::from_slice(&bytes)?;
                    store.put_stats_meta(&meta)?;
                    restored.push(e.path.clone());
                }
                // Merge：保留本地 meta（streak 等本机累积），跳过不计冲突。
            }
            "schema_file" => {
                if let Some(dir) = targets.user_schemas_dir {
                    let rel = crate::bundle::validate_entry_rel(&e.path, "schemas/")?;
                    if write_file(&dir.join(rel), &bytes, strategy)? {
                        restored.push(e.path.clone());
                    } else {
                        conflicts.push(e.path.clone());
                    }
                }
            }
            "schema_override_file" => {
                if let Some(dir) = targets.user_schema_overrides_dir {
                    let rel = crate::bundle::validate_entry_rel(&e.path, "schema_overrides/")?;
                    if write_file(&dir.join(rel), &bytes, strategy)? {
                        restored.push(e.path.clone());
                    } else {
                        conflicts.push(e.path.clone());
                    }
                }
            }
            "charset" => {
                if replace && cleared.insert("charset".into()) {
                    store.clear_charset_docs()?;
                }
                // 键取文本里的 `key`，不取文件名：文件名只是投影，文本才是真相。
                // 解析失败不让整次还原失败（与 common_chars 坏行同一条纪律），但也不
                // 静默——记进 conflicts，用户在结果里看得到「哪条没还原」。本 crate
                // 零日志依赖（见 scheme.rs），warn 不是选项。
                let t = text();
                match wind_config::charset_def::parse_doc(&t) {
                    Ok(doc) => {
                        store.set_charset_doc(&doc.def.key, &t)?;
                        restored.push(e.path.clone());
                    }
                    Err(_) => conflicts.push(e.path.clone()),
                }
            }
            RAW_FILE | "user_dict_file" | "user_dicts_meta" => {
                let Some(target) = raw_target(&e.path, store, targets.user_dir) else {
                    conflicts.push(e.path.clone());
                    continue;
                };
                let merged = registry(&e.path)
                    .filter(|_| !replace && target.is_file())
                    .and_then(|rel| {
                        let local = std::fs::read_to_string(&target).ok()?;
                        wind_store::raw_files::merge_registry(&rel, &local, &text(), &|src| {
                            restored.contains(&format!("{DATA_PREFIX}{src}"))
                        })
                    });
                // 单个文件写不了（被占用等）记为冲突，不中断整次还原
                let wrote = match &merged {
                    Some(m) => write_file(&target, m.as_bytes(), crate::merge::Strategy::Replace),
                    None => write_file(&target, &bytes, strategy),
                }
                .unwrap_or(false);
                if wrote {
                    if e.meta.get("exec").and_then(|v| v.as_bool()) == Some(true) {
                        let _ = set_executable(&target);
                    }
                    restored.push(e.path.clone());
                } else {
                    conflicts.push(e.path.clone());
                }
            }
            "theme_file" => {
                if let Some(dir) = targets.user_themes_dir {
                    let rel = crate::bundle::validate_entry_rel(&e.path, "themes/")?;
                    if write_file(&dir.join(rel), &bytes, strategy)? {
                        restored.push(e.path.clone());
                    } else {
                        conflicts.push(e.path.clone());
                    }
                }
            }
            _ => {} // 未知/空 schema 条目：静默忽略（向前兼容）
        }
    }
    Ok(RestoreResult {
        restored,
        conflicts,
        schemas_touched: schemas_touched.into_iter().collect(),
    })
}

pub struct ResetResult {
    /// 已恢复默认的条目（取备份包里的条目名，与还原结果同一口径）。
    pub removed: Vec<String>,
    /// 没能清掉的条目（正在外部编辑、文件被占用等）。
    pub skipped: Vec<String>,
    pub schemas_touched: Vec<String>,
}

/// 恢复默认：把 `manifest` 登记的内容从本机清掉。只动备份里有的条目，所以清掉的都能还原回来。
/// 调用方须先建好并校验过这份备份。`sections=None` 清全部。
pub fn reset_to_defaults(
    manifest: &Manifest,
    store: &Store,
    targets: &RestoreTargets,
    sections: Option<&[String]>,
) -> ResetResult {
    let mut r = ResetResult {
        removed: Vec::new(),
        skipped: Vec::new(),
        schemas_touched: Vec::new(),
    };
    let mut schemas: std::collections::BTreeSet<String> = Default::default();
    // 字符类整段只清一次，各条目共用结果
    let mut charsets: Option<bool> = None;
    for e in &manifest.contents {
        if e.r#type == SYNC_CONFIG {
            continue;
        }
        if sections.is_some_and(|ss| !ss.iter().any(|s| s == section_of(&e.r#type, &e.path))) {
            continue;
        }
        let schema = e.meta.get("schema").and_then(|v| v.as_str()).unwrap_or("");
        let file = |dir: Option<&Path>, prefix: &str| -> anyhow::Result<()> {
            let dir = dir.ok_or_else(|| anyhow::anyhow!("取不到目录"))?;
            let rel = crate::bundle::validate_entry_rel(&e.path, prefix)?;
            delete_file(&dir.join(rel), dir)
        };
        let single = |f: Option<&Path>| -> anyhow::Result<()> {
            let f = f.ok_or_else(|| anyhow::anyhow!("取不到路径"))?;
            delete_file(f, f.parent().unwrap_or(f))
        };
        let done: anyhow::Result<()> = (|| {
            match e.r#type.as_str() {
                "config" => single(targets.user_config_file),
                "compat" => single(targets.compat_file),
                "state" => single(targets.state_file),
                "dict" if !schema.is_empty() => {
                    if store.user_words_held(schema) {
                        anyhow::bail!("正在外部编辑");
                    }
                    store.clear_user_words(schema).map(drop)
                }
                "temp" if !schema.is_empty() => store.clear_temp_words(schema).map(drop),
                "freq" if !schema.is_empty() => store.clear_freq(schema).map(drop),
                "assoc_history" if !schema.is_empty() => {
                    store.clear_assoc_history(schema).map(drop)
                }
                "shadow" if !schema.is_empty() => store.clear_shadow(schema).map(drop),
                // 两种条目在同一个文件里
                "phrase" | SYSTEM_PHRASE_EDITS => store.reset_phrases().map(drop),
                "common_chars" => store.clear_common_char_overrides().map(drop),
                "quick_format" => store.import_quick_format_yaml("", true).map(drop),
                "completion" => wind_store::completion::CompletionKind::ALL
                    .into_iter()
                    .try_for_each(|k| store.clear_completions(k).map(drop)),
                "stats" | "stats_meta" => store.clear_stats().map(drop),
                "charset" => {
                    let ok = *charsets.get_or_insert_with(|| {
                        let editing = store.list_charset_docs().is_ok_and(|v| {
                            v.iter().any(|(k, _)| {
                                store.charset_path(k).is_ok_and(|p| store.is_editing(&p))
                            })
                        });
                        !editing && store.clear_charset_docs().is_ok()
                    });
                    if !ok {
                        anyhow::bail!("字符类未清空");
                    }
                    Ok(())
                }
                "schema_file" => file(targets.user_schemas_dir, "schemas/"),
                "schema_override_file" => {
                    file(targets.user_schema_overrides_dir, "schema_overrides/")
                }
                "theme_file" => file(targets.user_themes_dir, "themes/"),
                RAW_FILE => {
                    let p = raw_target(&e.path, store, targets.user_dir)
                        .ok_or_else(|| anyhow::anyhow!("不认识的位置"))?;
                    if store.is_editing(&p) {
                        anyhow::bail!("正在外部编辑");
                    }
                    let root = if e.path.starts_with(DATA_PREFIX) {
                        Some(store.user_text_dir())
                    } else {
                        targets.user_dir
                    };
                    delete_file(&p, root.unwrap_or(&p))
                }
                other => anyhow::bail!("不认识的条目类型 {other}"),
            }
        })();
        if done.is_err() {
            r.skipped.push(e.path.clone());
            continue;
        }
        if !schema.is_empty() {
            schemas.insert(schema.to_string());
        }
        r.removed.push(e.path.clone());
    }
    r.schemas_touched = schemas.into_iter().collect();
    r
}

/// 删一个文件，并收掉因此变空的上级目录（不含 `root` 本身）。已经不在的视为删好了。
fn delete_file(target: &Path, root: &Path) -> anyhow::Result<()> {
    if target.exists() {
        let _guard = wind_dict::reader_pool::is_pooled(target)
            .then(|| wind_dict::reader_pool::replacing(target));
        remove_or_set_aside(target)?;
    }
    let mut dir = target.parent();
    while let Some(d) = dir.filter(|d| *d != root && d.starts_with(root)) {
        if std::fs::remove_dir(d).is_err() {
            break; // 非空
        }
        dir = d.parent();
    }
    Ok(())
}

#[cfg(test)]
#[path = "backup_tests.rs"]
mod tests;
