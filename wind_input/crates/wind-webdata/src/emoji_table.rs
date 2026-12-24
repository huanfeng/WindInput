//! Emoji/OpenCC 词表的清单、浏览与用户表编辑。系统词表只读；编辑只接受清单中的用户表，
//! 按词更新，注释、无关词条和换行格式都留在原处。不会写入模块开关。
use super::str_param;
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use siphasher::sip128::{Hasher128, SipHasher13};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fs,
    hash::Hasher,
    path::PathBuf,
    sync::Mutex,
};
use wind_config::{Config, EmojiModuleEntry};
use wind_coordinator::web_host::WebDataHost;
use wind_dict::emojidict::{parse_opencc, select_sections};

const MAX_BYTES: usize = 2 * 1024 * 1024;
static WRITE: Mutex<()> = Mutex::new(());

/// 校验新表名，同时禁止覆盖任意一层的同名表或内置模块。
fn creation_path(id: &str) -> Result<PathBuf> {
    let name = id.to_ascii_lowercase();
    ensure!(
        !name.is_empty()
            && id.trim() == id
            && id.len() <= 180
            && id.chars().all(|c| c.is_alphanumeric() || " -_".contains(c)),
        "表名请使用文字、数字、空格、短横线或下划线，最多 180 字节"
    );
    ensure!(
        !matches!(
            name.as_str(),
            "con"
                | "prn"
                | "aux"
                | "nul"
                | "emoji_word"
                | "emoji_category"
                | "frost_emoji"
                | "frost_others"
        ) && !["com", "lpt"]
            .iter()
            .any(|prefix| name
                .strip_prefix(prefix)
                .is_some_and(|s| s.chars().count() == 1 && "0123456789¹²³".contains(s))),
        "这是系统或内置词表保留名称"
    );
    ensure!(
        !Config::emoji_modules(Config::data_dir().as_deref())
            .iter()
            .any(|m| m.id.eq_ignore_ascii_case(id)),
        "已有同名词表，请换一个名称"
    );
    let root = Config::user_config_dir().context("无法定位用户目录")?;
    let dir = root.join(wind_config::EMOJI_USER_DIR);
    if dir.try_exists()? {
        ensure!(
            dir.canonicalize()? == root.canonicalize()?.join(wind_config::EMOJI_USER_DIR),
            "用户目录异常"
        );
    }
    Ok(dir.join(format!("{id}.txt")))
}

/// 校验和确认使用同一份 UTF-8 原文。导入时不通过重排或拼接丢弃注释与换行。
fn inspect_import(text: &str) -> Result<usize> {
    ensure!(text.len() <= MAX_BYTES, "对照表超过 2 MB");
    let mut keys = HashSet::new();
    for (i, (line, _)) in lines(text.trim_start_matches('\u{feff}')).enumerate() {
        let n = i + 1;
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with("---") {
            continue;
        }
        let Some((word, values)) = line.split_once('\t') else {
            anyhow::bail!("第 {n} 行缺少 Tab 分隔符或候选符号");
        };
        ensure!(
            word.trim() == word
                && word.len() <= u16::MAX as usize
                && values.len() <= u16::MAX as usize
                && !line.contains('\u{feff}')
                && !word.chars().any(char::is_control)
                && !values.chars().any(char::is_control)
                && !parse_opencc(line).is_empty(),
            "第 {n} 行格式不正确，请用一个 Tab 分隔词和符号"
        );
        ensure!(keys.insert(word), "第 {n} 行的候选词重复，请先合并");
    }
    ensure!(!keys.is_empty(), "没有可导入的词条");
    Ok(keys.len())
}

pub(super) fn create(h: &(impl WebDataHost + ?Sized), p: &Value) -> Result<Value> {
    if let Some(reason) = h.storage_readonly_reason() {
        anyhow::bail!("{reason}")
    }
    let id = str_param(p, "id")?;
    let (text, count) = if p.get("text").is_some() {
        let raw = str_param(p, "text")?;
        (raw, inspect_import(raw)?)
    } else {
        ("", 0)
    };
    let _guard = WRITE.lock().unwrap_or_else(|e| e.into_inner());
    let path = creation_path(id)?;
    let preview = match p.get("preview") {
        None => false,
        Some(v) => v.as_bool().context("preview 必须为布尔值")?,
    };
    if !preview {
        fs::create_dir_all(path.parent().context("缺少用户目录")?)?;
        let path = creation_path(id)?;
        wind_config::emoji_table::write_new(&path, text)
            .context("无法新建词表，请检查文件名是否重复")?;
    }
    // 删除文件后同名开关仍可能存在。重建时沿用它，不替用户改配置。
    let cfg = h.emoji_config();
    let module_enabled = cfg.module_enabled(id);
    let active = cfg.enabled && module_enabled;
    let reloaded = !preview && active && h.reload_user_emoji(id);
    Ok(
        json!({"id":id,"count":count,"preview":preview,"revision":version(text),
        "moduleEnabled":module_enabled,"enabled":active,"reloaded":reloaded}),
    )
}

/// 只返回用户表原文，由设置端写入用户在文件对话框中选择的文件。
pub(super) fn export(p: &Value) -> Result<Value> {
    let (_, text) = load(str_param(p, "id")?)?;
    ensure!(
        version(&text) == str_param(p, "revision")?,
        "文件已变化，请先刷新再导出"
    );
    Ok(json!({"text":text}))
}

fn user_table(id: &str) -> Result<PathBuf> {
    Config::emoji_modules(Config::data_dir().as_deref())
        .iter()
        .find(|m| m.id == id)
        .and_then(wind_config::emoji_table::user_path)
        .context("没有找到可编辑的用户表，请刷新列表")
}

fn load(id: &str) -> Result<(PathBuf, String)> {
    let path = user_table(id)?;
    ensure!(
        fs::metadata(&path)?.len() <= MAX_BYTES as u64,
        "对照表超过 2 MB"
    );
    let text = fs::read_to_string(&path).context("无法读取 UTF-8 对照表")?;
    ensure!(text.len() <= MAX_BYTES, "对照表超过 2 MB");
    Ok((path, text))
}

fn version(text: &str) -> String {
    let mut h = SipHasher13::new();
    h.write(text.as_bytes());
    format!("{:032x}", h.finish128().as_u128())
}

/// rime-emoji 的两张表：不在附加模块清单里，各由一个独立的配置键开关。
const EMOJI_WORD: &str = "emoji_word";
const EMOJI_CATEGORY: &str = "emoji_category";

type Rows = Vec<(String, Vec<String>)>;

/// 一张可浏览的词表。
enum Table {
    /// rime-emoji 的表（键是繁体，由宿主归一成简体）。
    Rime(&'static str),
    Module(EmojiModuleEntry),
}

impl Table {
    fn find(id: &str) -> Result<Self> {
        match id {
            EMOJI_WORD => Ok(Self::Rime(EMOJI_WORD)),
            EMOJI_CATEGORY => Ok(Self::Rime(EMOJI_CATEGORY)),
            _ => Config::emoji_modules(Config::data_dir().as_deref())
                .into_iter()
                .find(|m| m.id == id)
                .map(Self::Module)
                .context("没有找到这张词表，请刷新列表"),
        }
    }

    fn file(&self) -> String {
        match self {
            Self::Rime(id) => format!("{}/{id}.txt", wind_config::EMOJI_USER_DIR),
            Self::Module(m) => m.file.clone(),
        }
    }

    fn read_text(&self) -> Result<String> {
        let path = Config::resolve_data_file(Config::data_dir().as_deref(), &self.file())
            .context("词表文件不存在")?;
        fs::read_to_string(path).context("无法读取词表（须为 UTF-8 文本）")
    }

    fn parse(&self, h: &(impl WebDataHost + ?Sized), text: &str) -> Rows {
        match self {
            Self::Rime(_) => h.parse_rime_emoji(text),
            Self::Module(m) => parse_opencc(&select_sections(text, &m.sections)),
        }
    }

    fn enabled(&self, cfg: &wind_config::config::EmojiConfig) -> bool {
        match self {
            Self::Rime(EMOJI_WORD) => true,
            Self::Rime(_) => cfg.categories,
            Self::Module(m) => cfg.module_enabled(&m.id),
        }
    }
}

/// 全部词表（含 rime-emoji 的两张）及开关、条数，供词库窗列出。
///
/// `editable` 为真的是用户词表，其余只能开关和浏览；`fixed` 的随总开关走，不能单独开关。
pub(super) fn tables(h: &(impl WebDataHost + ?Sized)) -> Result<Value> {
    let cfg = h.emoji_config();
    let rime = [
        (EMOJI_WORD, "基础 Emoji", "如「开心」→ 😄"),
        (EMOJI_CATEGORY, "Emoji 分类词", "如「动物」→ 整组动物 emoji"),
    ];
    let all = rime
        .into_iter()
        .map(|(id, label, desc)| {
            (
                Table::Rime(id),
                id.to_string(),
                label.to_string(),
                desc.to_string(),
            )
        })
        .chain(
            Config::emoji_modules(Config::data_dir().as_deref())
                .into_iter()
                .map(|m| {
                    let (id, label, desc) = (m.id.clone(), m.label.clone(), m.description.clone());
                    (Table::Module(m), id, label, desc)
                }),
        );
    // 白霜的多个模块取自同一份文件的不同分组，只读一次。
    let mut texts: HashMap<String, Option<String>> = HashMap::new();
    let items: Vec<Value> = all
        .map(|(t, id, label, description)| {
            let file = t.file();
            let text = texts
                .entry(file.clone())
                .or_insert_with(|| t.read_text().ok());
            let count = text.as_ref().map(|s| {
                let rows = t.parse(h, s);
                rows.iter().map(|(k, _)| k).collect::<HashSet<_>>().len()
            });
            let editable =
                matches!(&t, Table::Module(m) if wind_config::emoji_table::user_path(m).is_some());
            json!({
                "id": id, "label": label, "description": description, "file": file,
                "editable": editable, "fixed": id == EMOJI_WORD, "enabled": t.enabled(&cfg),
                "count": count.unwrap_or(0), "broken": count.is_none(),
            })
        })
        .collect();
    Ok(json!({"enabled": cfg.enabled, "tables": items}))
}

/// 读一张词表。用户表带 `revision`，供编辑时核对；其余 `readonly` 为真，没有版本。
pub(super) fn read(h: &(impl WebDataHost + ?Sized), p: &Value) -> Result<Value> {
    let id = str_param(p, "id")?;
    let table = Table::find(id)?;
    let editable =
        matches!(&table, Table::Module(m) if wind_config::emoji_table::user_path(m).is_some());
    let text = if editable {
        load(id)?.1
    } else {
        table.read_text()?
    };
    let cfg = h.emoji_config();
    let on = table.enabled(&cfg);
    let mut merged: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut seen = HashSet::new();
    for (word, symbols) in table.parse(h, &text) {
        let out = merged.entry(word.clone()).or_default();
        for symbol in symbols {
            if seen.insert((word.clone(), symbol.clone())) {
                out.push(symbol);
            }
        }
    }
    let items: Vec<Value> = merged
        .into_iter()
        .map(|(word, values)| json!({"word":word,"symbols":values.join(" ")}))
        .collect();
    let mut out = json!({"items":items,"readonly":!editable,"enabled":cfg.enabled && on, "moduleEnabled":on,
        "minChars":cfg.min_word_chars,"maxPerWord":cfg.max_per_word,"maxHosts":cfg.max_hosts,"scope":cfg.scope,"showAs":cfg.show_as});
    if editable {
        out["revision"] = json!(version(&text));
    }
    Ok(out)
}

/// 删除用户词表文件。读得出内容时须与打开时的版本一致；文件已损坏、读不出版本的，
/// 不带 `revision` 才删。开关留在配置里，重建同名表时沿用。
pub(super) fn delete_table(h: &(impl WebDataHost + ?Sized), p: &Value) -> Result<Value> {
    if let Some(reason) = h.storage_readonly_reason() {
        anyhow::bail!("{reason}")
    }
    let id = str_param(p, "id")?;
    let _guard = WRITE.lock().unwrap_or_else(|e| e.into_inner());
    let path = user_table(id)?;
    let expected = p.get("revision").and_then(Value::as_str);
    let current = load(id).ok().map(|(_, text)| version(&text));
    ensure!(
        current.as_deref() == expected,
        "词表已被其他程序修改，请先刷新再删除"
    );
    fs::remove_file(&path).context("无法删除词表文件")?;
    let cfg = h.emoji_config();
    if cfg.enabled && cfg.module_enabled(id) {
        // 表已不在清单里，刷新即卸下旧索引
        h.reload_user_emoji(id);
    }
    Ok(json!({"id":id,"deleted":true}))
}

// 按原始行切分，保留每条记录自己的行结束符。包括旧工具写出的孤立 CR。
fn lines(text: &str) -> impl Iterator<Item = (&str, &str)> {
    let mut rest = text;
    std::iter::from_fn(move || {
        if rest.is_empty() {
            return None;
        }
        let n = rest.find(['\r', '\n']).unwrap_or(rest.len());
        let (body, tail) = rest.split_at(n);
        let len = if tail.starts_with("\r\n") {
            2
        } else {
            usize::from(!tail.is_empty())
        };
        let (ending, next) = tail.split_at(len);
        rest = next;
        Some((body, ending))
    })
}

fn update(text: &str, old: &str, word: &str, symbols: &str) -> Result<String> {
    ensure!(
        !word.is_empty()
            && word.trim() == word
            && !word.starts_with('#')
            && !word.starts_with("---")
            && !word.chars().any(char::is_control)
            && !word.contains('\u{feff}')
            && word.len() <= u16::MAX as usize,
        "请输入有效候选词"
    );
    ensure!(
        !symbols.chars().any(char::is_control) && !symbols.contains('\u{feff}'),
        "请用空格分隔符号，不能含换行或 Tab"
    );
    let mut seen = HashSet::new();
    let vals: Vec<_> = symbols
        // OpenCC 只用半角空格分隔候选，全角空格可能是候选的一部分。
        .split(' ')
        .filter(|s| !s.is_empty())
        .filter(|v| seen.insert(*v))
        .collect();
    ensure!(
        !symbols.trim().is_empty() && vals.join(" ").len() <= u16::MAX as usize,
        "请填写符号，合计不得超过 65535 字节"
    );
    let prefix = if vals.first() == Some(&word) {
        format!("{word} ")
    } else {
        String::new()
    };
    let entry = format!("{word}\t{prefix}{}", vals.join(" "));
    let mut output = String::new();
    let body = if let Some(rest) = text.strip_prefix('\u{feff}') {
        output.push('\u{feff}');
        rest
    } else {
        text
    };
    let mut found = false;
    let mut default_eol = None;
    for (line, eol) in lines(body) {
        if !eol.is_empty() {
            default_eol.get_or_insert(eol);
        }
        let key = line.trim().split_once('\t').map(|(k, _)| k);
        if !old.is_empty() && key == Some(old) {
            let (_, current) = parse_opencc(line)
                .into_iter()
                .next()
                .context("不能修改注释、分组标题或无效词条")?;
            ensure!(!found, "这个词分散在多行，请先合并后再编辑");
            let unchanged = old == word && current == vals;
            output.push_str(if unchanged { line } else { &entry });
            found = true;
        } else {
            ensure!(key != Some(word), "已存在同名候选词，请编辑原条目");
            output.push_str(line);
        }
        output.push_str(eol);
    }
    if old.is_empty() {
        let eol = default_eol.unwrap_or("\n");
        if !body.is_empty() && !body.ends_with(['\r', '\n']) {
            output.push_str(eol)
        }
        output.push_str(&entry);
        output.push_str(eol);
    } else {
        ensure!(found, "原词条已变化，请刷新")
    }
    ensure!(output.len() <= MAX_BYTES, "对照表超过 2 MB");
    Ok(output)
}

/// 仅移除目标行及其行尾。BOM 属于文件，首行被删除时也要保留。
fn remove_entry(text: &str, word: &str) -> Result<String> {
    ensure!(!word.is_empty(), "请输入有效候选词");
    let body = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut offset = text.len() - body.len();
    let mut target = None;
    for (line, eol) in lines(body) {
        let end = offset + line.len() + eol.len();
        if line
            .trim_start()
            .split_once('\t')
            .is_some_and(|(key, _)| key == word)
        {
            ensure!(target.is_none(), "这个词分散在多行，请先合并后再删除");
            ensure!(
                parse_opencc(line)
                    .first()
                    .is_some_and(|(key, _)| key == word),
                "不能删除注释、分组标题或无效词条"
            );
            target = Some(offset..end);
        }
        offset = end;
    }
    let range = target.context("原词条已变化，请刷新")?;
    let mut result = text.to_owned();
    result.replace_range(range, "");
    Ok(result)
}

pub(super) fn save(h: &(impl WebDataHost + ?Sized), p: &Value) -> Result<Value> {
    edit(h, p, |text| {
        update(
            text,
            str_param(p, "original")?,
            str_param(p, "word")?,
            str_param(p, "symbols")?,
        )
    })
}

pub(super) fn delete(h: &(impl WebDataHost + ?Sized), p: &Value) -> Result<Value> {
    edit(h, p, |text| remove_entry(text, str_param(p, "word")?))
}

fn edit(
    h: &(impl WebDataHost + ?Sized),
    p: &Value,
    change: impl FnOnce(&str) -> Result<String>,
) -> Result<Value> {
    if let Some(reason) = h.storage_readonly_reason() {
        anyhow::bail!("{reason}")
    }
    let _guard = WRITE.lock().unwrap_or_else(|e| e.into_inner());
    let id = str_param(p, "id")?;
    let (path, text) = load(id)?;
    ensure!(
        version(&text) == str_param(p, "revision")?,
        "文件已被其他程序修改，请先刷新再编辑"
    );
    let next = change(&text)?;
    if text != next {
        ensure!(
            !fs::metadata(&path)?.permissions().readonly(),
            "对照表为只读"
        );
        ensure!(load(id)?.1 == text, "文件已被其他程序修改，请先刷新再编辑");
        wind_config::app_compat::write_atomic(&path, &next)?;
    }
    let cfg = h.emoji_config();
    let active = cfg.enabled && cfg.module_enabled(id);
    let reloaded = active && h.reload_user_emoji(id);
    let mut result = json!({"enabled":active,"reloaded":reloaded,"revision":version(&next)});
    // 最后一条删除后，核心已卸载旧索引，空表不会挂载新索引。
    if active && !reloaded {
        result["empty"] = json!(parse_opencc(&next).is_empty());
    }
    Ok(result)
}

#[cfg(test)]
#[path = "emoji_table_tests.rs"]
mod tests;
