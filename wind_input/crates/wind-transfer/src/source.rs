//! 安装来源表：记录每个已装条目是「市场装的」还是「用户选文件导入的」。
//!
//! 单个 JSON 文件，键 `<类别>/<id>`（如 `theme/dark`）。来源不写进主题目录或主题文件：
//! 目录会被同步带到别的设备，文件会随导出包外流。没有记录 = 来源未知，界面不标注。
//! 读写失败只影响来源标注，不得拖累导入本身，所以写入返回 `Result` 由调用方决定是否忽略。

use std::collections::BTreeMap;
use std::path::Path;

use serde::{Deserialize, Serialize};

/// 来源表文件名（放在用户数据目录下）。
pub const SOURCES_FILE: &str = "install_sources.json";

/// 一个条目的安装来源。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Origin {
    /// 从市场安装，带条目 ID 与当时的版本号。
    Market {
        market_id: String,
        #[serde(default)]
        version: String,
        #[serde(default)]
        at: u64,
    },
    /// 用户选文件 / 粘贴导入。
    File {
        #[serde(default)]
        at: u64,
    },
}

impl Origin {
    /// 界面用的短标识：`market` / `file`。
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Market { .. } => "market",
            Self::File { .. } => "file",
        }
    }
}

type Table = BTreeMap<String, Origin>;

/// 键 = `<类别>/<id>`。
pub fn key(category: &str, id: &str) -> String {
    format!("{category}/{id}")
}

/// 读整张表。文件不存在、损坏都当空表：来源只是标注，不值得为它报错。
fn load(path: &Path) -> Table {
    std::fs::read(path)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

/// 取一个条目的来源。
pub fn lookup(path: &Path, category: &str, id: &str) -> Option<Origin> {
    load(path).remove(&key(category, id))
}

/// 写入（覆盖）一个条目的来源。先写 `.tmp` 再改名，中途失败旧表原封不动。
pub fn record(path: &Path, category: &str, id: &str, origin: Origin) -> anyhow::Result<()> {
    let mut t = load(path);
    t.insert(key(category, id), origin);
    save(path, &t)
}

/// 删除一个条目的记录（条目被删时调用）。没有记录时不动文件。
pub fn forget(path: &Path, category: &str, id: &str) -> anyhow::Result<()> {
    let mut t = load(path);
    if t.remove(&key(category, id)).is_none() {
        return Ok(());
    }
    save(path, &t)
}

fn save(path: &Path, t: &Table) -> anyhow::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_vec_pretty(t)?)?;
    std::fs::rename(&tmp, path).inspect_err(|_| {
        let _ = std::fs::remove_file(&tmp);
    })?;
    Ok(())
}

#[cfg(test)]
#[path = "source_tests.rs"]
mod tests;
