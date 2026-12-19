//! 通用词库（设计 `universal-dicts.md` §3）：`<数据目录>/universal/<id>.dict.yaml`，文字 + 可选
//! 拼音 + 可选权重，方案无关；登记（开关、生效范围、来源）在 `universal/index.toml`。
//! 这里只管文件与登记，按方案派生编码归引擎。

use crate::store::Store;
use crate::user_dicts::validate_name;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use wind_userdata::issues::{self, IssueKind};
use wind_userdata::text::fold;

/// 通用词库目录名（相对用户数据目录）。
pub const DIR: &str = "universal";
/// 登记文件名（相对 [`DIR`]）。
pub const INDEX: &str = "index.toml";
/// 通用词库 id 前缀（方案词库表里）。
pub const ID_PREFIX: &str = "universal:";
const SUFFIX: &str = ".dict.yaml";
const INDEX_BANNER: &str = "# 清风输入法通用词库登记";
const FILE_BANNER: &str = "# 清风输入法通用词库";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Category {
    #[default]
    General,
    /// 人名库：影响注音。
    Name,
}

impl Category {
    fn as_str(self) -> &'static str {
        match self {
            Category::General => "general",
            Category::Name => "name",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UEntry {
    pub text: String,
    /// 归一后的拼音（音节单空格分隔，`ü` 写作 `v`）。
    pub pinyin: Option<String>,
    pub weight: Option<i32>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UDict {
    pub name: String,
    pub version: String,
    /// 文件头 `group`：词库窗中栏按它分组，空 = 不分组。
    pub group: String,
    pub category: Category,
    pub entries: Vec<UEntry>,
    /// 解析不了而跳过的行数（含解析不了的文件头）。
    pub bad_lines: usize,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Origin {
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub market_id: String,
    #[serde(default)]
    pub version: String,
    /// 写入后文件的 sha256（小写十六进制），由写入方按落盘正文算，判定「本地改过」用。
    #[serde(default)]
    pub sha256: String,
    /// 安装时的下载地址（检查更新据此找回市场域）。
    #[serde(default)]
    pub url: String,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Registration {
    pub id: String,
    #[serde(default)]
    pub enabled: bool,
    /// 关闭生效的方案 id。
    #[serde(default)]
    pub off_schemas: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<Origin>,
}

impl Registration {
    fn unregistered(id: &str) -> Self {
        Registration {
            id: id.to_string(),
            enabled: false,
            off_schemas: Vec::new(),
            origin: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UniversalInfo {
    pub id: String,
    pub label: String,
    pub group: String,
    pub enabled: bool,
    pub off_schemas: Vec<String>,
    pub entries: usize,
    pub bad_lines: usize,
    /// 相对数据目录、`/` 分隔。
    pub file: String,
    pub origin: Option<Origin>,
    /// 有 `origin.sha256` 且与当前文件内容的 sha256 不同。
    pub modified: bool,
}

pub fn dir(text_dir: &Path) -> PathBuf {
    text_dir.join(DIR)
}

pub fn source_path(text_dir: &Path, id: &str) -> PathBuf {
    dir(text_dir).join(format!("{id}{SUFFIX}"))
}

fn index_path(text_dir: &Path) -> PathBuf {
    dir(text_dir).join(INDEX)
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// 拼音归一：小写、`'` 当分隔、`ü` 写作 `v`、空白合一。含 a-z / ü / v 以外的字符为 None；空串也为 None。
pub fn normalize_pinyin(s: &str) -> Option<String> {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            'a'..='z' => out.push(c),
            'A'..='Z' => out.push(c.to_ascii_lowercase()),
            'ü' | 'Ü' => out.push('v'),
            c if c.is_whitespace() || c == '\'' => out.push(' '),
            _ => return None,
        }
    }
    let joined = out.split_whitespace().collect::<Vec<_>>().join(" ");
    (!joined.is_empty()).then_some(joined)
}

/// 三列的位置；`None` 表示按内容自动识别。
#[derive(Clone, Copy)]
struct Columns {
    text: usize,
    pinyin: Option<usize>,
    weight: Option<usize>,
}

fn columns_from_header(names: &[String]) -> Columns {
    let pos = |want: &str| {
        names
            .iter()
            .position(|n| n.trim().eq_ignore_ascii_case(want))
    };
    Columns {
        text: pos("text").unwrap_or(0),
        pinyin: pos("pinyin"),
        weight: pos("weight"),
    }
}

/// 一行 → 词条；解析不了为 None。
fn parse_line(line: &str, cols: Option<Columns>) -> Option<UEntry> {
    let f: Vec<&str> = line.split('\t').collect();
    let cell = |i: usize| f.get(i).map(|s| s.trim()).unwrap_or("");
    let text_col = cols.map_or(0, |c| c.text);
    let text = cell(text_col);
    if text.is_empty() {
        return None;
    }
    let (pinyin_raw, weight_raw) = match cols {
        Some(c) => (c.pinyin.map_or("", cell), c.weight.map_or("", cell)),
        None => {
            let c1 = cell(1);
            if c1.parse::<i32>().is_ok() {
                ("", c1)
            } else {
                (c1, cell(2))
            }
        }
    };
    let pinyin = if pinyin_raw.is_empty() {
        None
    } else {
        Some(normalize_pinyin(pinyin_raw)?)
    };
    let weight = if weight_raw.is_empty() {
        None
    } else {
        Some(weight_raw.parse::<i32>().ok()?)
    };
    Some(UEntry {
        text: text.to_string(),
        pinyin,
        weight,
    })
}

fn parse_body<'a>(lines: impl Iterator<Item = &'a str>, cols: Option<Columns>, d: &mut UDict) {
    for line in lines {
        let line = line.trim_end_matches('\r');
        if line.trim().is_empty() || line.starts_with('#') {
            continue;
        }
        match parse_line(line, cols) {
            Some(e) => d.entries.push(e),
            None => d.bad_lines += 1,
        }
    }
}

fn yaml_scalar(v: &serde_yaml::Value, key: &str) -> String {
    match v.get(key) {
        Some(serde_yaml::Value::String(s)) => s.trim().to_string(),
        Some(serde_yaml::Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

/// 首个非空、非注释行是 `---` 即通用词库格式，否则按纯词表。
pub fn is_universal_format(content: &str) -> bool {
    wind_utils::text::normalize_input(content)
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty() && !l.starts_with('#'))
        .is_some_and(|l| l == "---")
}

/// 解析 `dict.yaml` 形态的通用词库（文件头 `---`…`...` 可缺）。
pub fn parse(content: &str) -> UDict {
    let normalized = wind_utils::text::normalize_input(content);
    let lines: Vec<&str> = normalized.lines().collect();
    let mut d = UDict::default();
    let first = lines
        .iter()
        .position(|l| !l.trim().is_empty() && !l.starts_with('#'));
    let mut body_from = 0;
    let mut cols = None;
    if let Some(s) = first
        && lines[s].trim_end() == "---"
        && let Some(e) = lines[s + 1..].iter().position(|l| l.trim_end() == "...")
    {
        let end = s + 1 + e;
        let head = lines[s + 1..end].join("\n");
        match serde_yaml::from_str::<serde_yaml::Value>(&head) {
            Ok(v) if v.is_mapping() => {
                d.name = yaml_scalar(&v, "name");
                d.version = yaml_scalar(&v, "version");
                d.group = yaml_scalar(&v, "group");
                if yaml_scalar(&v, "category") == "name" {
                    d.category = Category::Name;
                }
                if let Some(seq) = v.get("columns").and_then(|c| c.as_sequence()) {
                    let names: Vec<String> = seq
                        .iter()
                        .map(|x| x.as_str().unwrap_or("").to_string())
                        .collect();
                    cols = Some(columns_from_header(&names));
                }
            }
            _ => d.bad_lines += 1,
        }
        body_from = end + 1;
    }
    parse_body(lines[body_from..].iter().copied(), cols, &mut d);
    d
}

/// 纯词表（无文件头）：每行同正文规则。
pub fn parse_wordlist(content: &str, name: &str) -> UDict {
    let normalized = wind_utils::text::normalize_input(content);
    let mut d = UDict {
        name: name.to_string(),
        ..UDict::default()
    };
    parse_body(normalized.lines(), None, &mut d);
    d
}

fn quoted(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if c.is_control() => out.push(' '),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// 写出三列形态（`text\tpinyin\tweight`，缺省列留空）。
pub fn render(d: &UDict) -> String {
    let flat = |s: &str| s.replace(['\t', '\r', '\n'], " ");
    let mut out = format!("{FILE_BANNER}\n---\nname: {}\n", quoted(&d.name));
    if !d.version.is_empty() {
        out.push_str(&format!("version: {}\n", quoted(&d.version)));
    }
    if !d.group.is_empty() {
        out.push_str(&format!("group: {}\n", quoted(&d.group)));
    }
    out.push_str(&format!(
        "kind: universal\ncategory: {}\ncolumns: [text, pinyin, weight]\n...\n",
        d.category.as_str()
    ));
    for e in &d.entries {
        out.push_str(&flat(&e.text));
        out.push('\t');
        out.push_str(e.pinyin.as_deref().unwrap_or(""));
        out.push('\t');
        if let Some(w) = e.weight {
            out.push_str(&w.to_string());
        }
        out.push('\n');
    }
    out
}

/// 登记文件里的内容；坏 ⇒ 按全未启用并登记问题，读不了 ⇒ 沿用进程内上次读到的。
type LastIndex = HashMap<PathBuf, toml::Value>;
static LAST_INDEX: std::sync::LazyLock<std::sync::Mutex<LastIndex>> =
    std::sync::LazyLock::new(Default::default);

fn load_index(text_dir: &Path) -> Vec<Registration> {
    load_index_at(&index_path(text_dir), "dict", "通用词库")
}

/// 读登记文件 `p` 里 `key` 数组；`what` 只用于日志。通用词库与短语组共用。
pub(crate) fn load_index_at<T: serde::de::DeserializeOwned>(
    p: &Path,
    key: &str,
    what: &str,
) -> Vec<T> {
    let isolated = || {
        issues::list_under(p)
            .iter()
            .any(|i| i.path == p && i.kind == IssueKind::Isolated)
    };
    let mut last = LAST_INDEX.lock().unwrap_or_else(|e| e.into_inner());
    match fold::read_text(p) {
        Err(e) => {
            tracing::warn!("{} 读取失败，{what}沿用上次的登记：{e:#}", p.display());
            last.get(p)
                .and_then(|v| v.clone().try_into::<Vec<T>>().ok())
                .unwrap_or_default()
        }
        Ok(None) => {
            if isolated() {
                issues::clear(p);
            }
            last.remove(p);
            Vec::new()
        }
        Ok(Some((b, _))) => {
            let parsed = std::str::from_utf8(&b)
                .ok()
                .and_then(|s| s.parse::<toml::Table>().ok())
                .and_then(|mut t| {
                    let v = t
                        .remove(key)
                        .unwrap_or_else(|| toml::Value::Array(Vec::new()));
                    let list = v.clone().try_into::<Vec<T>>().ok()?;
                    Some((v, list))
                });
            match parsed {
                Some((raw, list)) => {
                    if isolated() {
                        issues::clear(p);
                    }
                    last.insert(p.to_path_buf(), raw);
                    list
                }
                None => {
                    if !isolated() {
                        tracing::warn!("{} 无法解析，{what}按全未启用处理", p.display());
                        issues::report(p, IssueKind::Isolated);
                    }
                    Vec::new()
                }
            }
        }
    }
}

fn scan_ids(text_dir: &Path) -> Vec<String> {
    let Ok(rd) = std::fs::read_dir(dir(text_dir)) else {
        return Vec::new();
    };
    let mut ids: Vec<String> = rd
        .flatten()
        .filter_map(|e| {
            let file = e.file_name().to_str()?.to_string();
            let id = file.strip_suffix(SUFFIX)?;
            (e.path().is_file() && validate_name(id).is_ok()).then(|| id.to_string())
        })
        .collect();
    ids.sort();
    ids
}

/// 目录里每个 `*.dict.yaml` 一项，按 id 排序；index 没登记的按未启用，登记了但文件不在的忽略。
pub fn registrations(text_dir: &Path) -> Vec<Registration> {
    let idx = load_index(text_dir);
    scan_ids(text_dir)
        .into_iter()
        .map(|id| {
            idx.iter()
                .find(|r| r.id == id)
                .cloned()
                .unwrap_or_else(|| Registration::unregistered(&id))
        })
        .collect()
}

/// 登记文件与各源文件的内容指纹（`dict.reload` 全量扫描时比对有没有变）。
pub fn fingerprint(text_dir: &Path) -> String {
    let mut s = crate::user_dicts::file_fingerprint(&index_path(text_dir));
    for id in scan_ids(text_dir) {
        s.push_str(&format!(
            "|{id}={}",
            crate::user_dicts::file_fingerprint(&source_path(text_dir, &id))
        ));
    }
    s
}

/// 校验、归一并按 (文字, 拼音) 去重（权重取大）。
fn prepare_entries(entries: &[UEntry]) -> anyhow::Result<Vec<UEntry>> {
    let mut out: Vec<UEntry> = Vec::with_capacity(entries.len());
    let mut at: HashMap<(String, Option<String>), usize> = HashMap::new();
    for e in entries {
        let text = e.text.trim();
        if text.is_empty() || text.contains(['\t', '\r', '\n']) {
            anyhow::bail!("词条文字不能为空，也不能含制表符或换行：{:?}", e.text);
        }
        // 词库格式里 `#` 开头的行是注释，写进去读回来就没了
        if text.starts_with('#') {
            anyhow::bail!("词条文字不能以 # 开头：{text:?}");
        }
        let pinyin = match e.pinyin.as_deref().map(str::trim).filter(|p| !p.is_empty()) {
            Some(p) => Some(
                normalize_pinyin(p).ok_or_else(|| anyhow::anyhow!("拼音不合法：{text} {p:?}"))?,
            ),
            None => None,
        };
        match at.get(&(text.to_string(), pinyin.clone())) {
            Some(&i) => out[i].weight = out[i].weight.max(e.weight),
            None => {
                at.insert((text.to_string(), pinyin.clone()), out.len());
                out.push(UEntry {
                    text: text.to_string(),
                    pinyin,
                    weight: e.weight,
                });
            }
        }
    }
    Ok(out)
}

fn parse_file(p: &Path) -> anyhow::Result<(UDict, Vec<u8>)> {
    let Some((b, _)) = fold::read_text(p)? else {
        anyhow::bail!("通用词库不存在：{}", p.display());
    };
    let s = String::from_utf8_lossy(&b);
    Ok((parse(&s), b))
}

pub(crate) fn origin_value(o: &Origin) -> toml::Value {
    let mut t = toml::Table::new();
    for (k, v) in [
        ("kind", &o.kind),
        ("market_id", &o.market_id),
        ("version", &o.version),
        ("sha256", &o.sha256),
        ("url", &o.url),
    ] {
        t.insert(k.into(), toml::Value::String(v.clone()));
    }
    toml::Value::Table(t)
}

pub(crate) fn id_of(v: &toml::Value) -> Option<&str> {
    v.get("id").and_then(|i| i.as_str())
}

/// 登记里取（没有就新建、未启用）某 id 的表。
pub(crate) fn entry_mut<'a>(list: &'a mut Vec<toml::Value>, id: &str) -> &'a mut toml::Table {
    let i = list
        .iter()
        .position(|v| id_of(v) == Some(id))
        .unwrap_or_else(|| {
            let mut t = toml::Table::new();
            t.insert("id".into(), toml::Value::String(id.to_string()));
            t.insert("enabled".into(), toml::Value::Boolean(false));
            list.push(toml::Value::Table(t));
            list.len() - 1
        });
    list[i].as_table_mut().expect("登记项总是表")
}

/// 来源的 sha256 一律按落盘正文重算：调用方给的值不作数（否则能伪造「未修改」）。
pub(crate) fn stamped(origin: Option<Origin>, text: &str) -> Option<Origin> {
    origin.map(|o| Origin {
        sha256: sha256_hex(text.as_bytes()),
        ..o
    })
}

pub(crate) fn set_origin(t: &mut toml::Table, origin: Option<&Origin>) {
    match origin {
        Some(o) => {
            t.insert("origin".into(), origin_value(o));
        }
        None => {
            t.remove("origin");
        }
    }
}

impl Store {
    fn universal_file(&self, id: &str) -> anyhow::Result<PathBuf> {
        validate_name(id)?;
        let p = source_path(self.user_text_dir(), id);
        if !p.is_file() {
            anyhow::bail!("通用词库不存在：{id}");
        }
        Ok(p)
    }

    /// 改登记（读成 toml 表再改，保留未知键）：`f` 返回 false（没改）就不写。格式坏的先另存留存再从空表改。
    fn modify_universal_index(
        &self,
        f: impl FnOnce(&mut Vec<toml::Value>) -> bool,
    ) -> anyhow::Result<()> {
        let p = index_path(self.user_text_dir());
        self.modify_index_at(&p, "dict", INDEX_BANNER, f)
    }

    /// 改登记文件 `p` 里 `key` 数组，其余同 `modify_universal_index`；与短语集共用。
    pub(crate) fn modify_index_at(
        &self,
        p: &Path,
        key: &str,
        banner: &str,
        f: impl FnOnce(&mut Vec<toml::Value>) -> bool,
    ) -> anyhow::Result<()> {
        let p = p.to_path_buf();
        self.check_not_editing(&p)?;
        let (mut table, mut fp, corrupt) = match fold::read_text(&p)? {
            None => (toml::Table::new(), fold::fingerprint(None), false),
            Some((b, _)) => {
                let fp = fold::fingerprint(Some(&b));
                match std::str::from_utf8(&b)
                    .ok()
                    .and_then(|s| s.parse::<toml::Table>().ok())
                {
                    Some(t) => (t, fp, false),
                    None => (toml::Table::new(), fp, true),
                }
            }
        };
        let mut list = match table.remove(key) {
            Some(toml::Value::Array(a)) => a,
            _ => Vec::new(),
        };
        if !f(&mut list) {
            return Ok(());
        }
        if corrupt && let Some(kept) = fold::preserve_corrupt(&p)? {
            issues::report(
                &p,
                IssueKind::Rebuilt {
                    kept_as: fold::kept_as(&kept),
                },
            );
            fp = fold::fingerprint(None);
        }
        table.insert(key.into(), toml::Value::Array(list));
        let text = format!("{banner}\n{}", toml::to_string(&table)?);
        fold::commit_text(&p, text.as_bytes(), Some(&fp))
    }

    pub fn list_universal(&self) -> anyhow::Result<Vec<UniversalInfo>> {
        let root = self.user_text_dir();
        Ok(registrations(root)
            .into_iter()
            .map(|r| {
                let p = source_path(root, &r.id);
                let (label, group, entries, bad_lines, modified) = match parse_file(&p) {
                    Ok((d, bytes)) => {
                        issues::report_parse(&p, d.bad_lines);
                        let modified = r.origin.as_ref().is_some_and(|o| {
                            !o.sha256.is_empty()
                                && !o.sha256.eq_ignore_ascii_case(&sha256_hex(&bytes))
                        });
                        (d.name, d.group, d.entries.len(), d.bad_lines, modified)
                    }
                    Err(_) => {
                        issues::report(&p, IssueKind::Isolated);
                        (String::new(), String::new(), 0, 0, false)
                    }
                };
                UniversalInfo {
                    label: if label.is_empty() {
                        r.id.clone()
                    } else {
                        label
                    },
                    group,
                    file: format!("{DIR}/{}{SUFFIX}", r.id),
                    enabled: r.enabled,
                    off_schemas: r.off_schemas,
                    entries,
                    bad_lines,
                    origin: r.origin,
                    modified,
                    id: r.id,
                }
            })
            .collect())
    }

    /// 整写成新通用词库并登记（`enable` 决定总开关）；id 已存在报错。返回写入条数（同文字同拼音只留一条）。
    pub fn import_universal(
        &self,
        id: &str,
        dict: &UDict,
        origin: Option<Origin>,
        enable: bool,
    ) -> anyhow::Result<usize> {
        self.ensure_writable()?;
        validate_name(id)?;
        let p = source_path(self.user_text_dir(), id);
        if p.exists() {
            anyhow::bail!("通用词库已存在：{id}");
        }
        self.check_not_editing(&p)?;
        let entries = prepare_entries(&dict.entries)?;
        let text = render(&UDict {
            entries,
            ..dict.clone()
        });
        let n = text.lines().filter(|l| l.contains('\t')).count();
        // 期望指纹 absent：落盘前有人抢先放了同名文件就放弃，不覆盖
        fold::commit_text(&p, text.as_bytes(), Some(&fold::fingerprint(None)))?;
        let origin = stamped(origin, &text);
        self.modify_universal_index(|list| {
            let t = entry_mut(list, id);
            t.insert("enabled".into(), toml::Value::Boolean(enable));
            t.remove("off_schemas");
            set_origin(t, origin.as_ref());
            true
        })?;
        Ok(n)
    }

    /// 覆盖已有通用词库的内容（更新用）：保留开关与生效范围；`origin` 为 None 则清掉来源记录。
    pub fn replace_universal(
        &self,
        id: &str,
        dict: &UDict,
        origin: Option<Origin>,
    ) -> anyhow::Result<usize> {
        self.ensure_writable()?;
        let p = self.universal_file(id)?;
        self.check_not_editing(&p)?;
        let entries = prepare_entries(&dict.entries)?;
        let n = entries.len();
        let (_, old) = parse_file(&p)?;
        let text = render(&UDict {
            entries,
            ..dict.clone()
        });
        fold::commit_text(&p, text.as_bytes(), Some(&fold::fingerprint(Some(&old))))?;
        let origin = stamped(origin, &text);
        self.modify_universal_index(|list| {
            set_origin(entry_mut(list, id), origin.as_ref());
            true
        })?;
        Ok(n)
    }

    pub fn set_universal_enabled(&self, id: &str, enabled: bool) -> anyhow::Result<()> {
        self.ensure_writable()?;
        self.universal_file(id)?;
        self.modify_universal_index(|list| {
            let t = entry_mut(list, id);
            let was = t.get("enabled").and_then(|v| v.as_bool());
            t.insert("enabled".into(), toml::Value::Boolean(enabled));
            was != Some(enabled)
        })
    }

    /// 记关闭生效的方案（整体替换）。
    pub fn set_universal_scope(&self, id: &str, off_schemas: Vec<String>) -> anyhow::Result<()> {
        self.ensure_writable()?;
        self.universal_file(id)?;
        let mut off = off_schemas;
        off.sort();
        off.dedup();
        self.modify_universal_index(|list| {
            let t = entry_mut(list, id);
            let new = toml::Value::Array(off.iter().cloned().map(toml::Value::String).collect());
            let same = t
                .get("off_schemas")
                .unwrap_or(&toml::Value::Array(Vec::new()))
                == &new;
            if off.is_empty() {
                t.remove("off_schemas");
            } else {
                t.insert("off_schemas".into(), new);
            }
            !same
        })
    }

    /// 删文件和登记。
    pub fn delete_universal(&self, id: &str) -> anyhow::Result<()> {
        self.ensure_writable()?;
        let p = self.universal_file(id)?;
        self.check_not_editing(&p)?;
        self.check_not_editing(&index_path(self.user_text_dir()))?;
        std::fs::remove_file(&p)?;
        fold::remove_backup(&p);
        issues::clear(&p);
        self.modify_universal_index(|list| {
            let before = list.len();
            list.retain(|v| id_of(v) != Some(id));
            list.len() != before
        })
    }

    pub fn universal_entries(&self, id: &str) -> anyhow::Result<UDict> {
        let p = self.universal_file(id)?;
        Ok(parse_file(&p)?.0)
    }

    /// 改正文（保留名称、版本、类别）。返回写入条数。
    pub fn write_universal_entries(&self, id: &str, entries: Vec<UEntry>) -> anyhow::Result<usize> {
        self.ensure_writable()?;
        let p = self.universal_file(id)?;
        self.check_not_editing(&p)?;
        let entries = prepare_entries(&entries)?;
        let n = entries.len();
        let (head, old) = parse_file(&p)?;
        let text = render(&UDict {
            entries,
            bad_lines: 0,
            ..head
        });
        if text.as_bytes() != old.as_slice() {
            fold::commit_text(&p, text.as_bytes(), Some(&fold::fingerprint(Some(&old))))?;
        }
        Ok(n)
    }
}

#[cfg(test)]
#[path = "universal_tests.rs"]
mod tests;
