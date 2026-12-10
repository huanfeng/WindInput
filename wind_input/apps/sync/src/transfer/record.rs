//! 传输记录：JSON Lines，一行一条；同一 id 多次追加以最后一行为准。
//! 损坏行跳过不报错；只保留最近 [`MAX_RECORDS`] 条、[`MAX_AGE_MS`] 内的。

use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, Weak};

use serde::{Deserialize, Serialize};

/// 记录文件名（放在本机同步数据目录下）。
pub const LOG_FILE: &str = wind_sync_ipc::TRANSFER_LOG_FILE;

/// 最多保留条数。
pub const MAX_RECORDS: usize = 200;
/// 最长保留时间：90 天。
pub const MAX_AGE_MS: u64 = 90 * 24 * 3600 * 1000;

// 方向与状态定义在 ipc crate，记录文件与界面共用同一份。
pub use wind_sync_ipc::{Direction, TransferState};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TransferRecord {
    pub id: String,
    pub dir: Direction,
    pub peer: String,
    /// 清洗后的文件名
    pub name: String,
    pub size: u64,
    /// 毫秒时间戳
    pub ts: u64,
    pub state: TransferState,
    /// 落盘路径；未落盘为空
    pub path: String,
}

pub struct TransferLog {
    path: PathBuf,
    /// 进程内串行化追加与压缩
    lock: Mutex<()>,
}

impl TransferLog {
    /// 不碰磁盘；文件在首次追加时创建。
    pub fn open(path: PathBuf) -> TransferLog {
        TransferLog {
            path,
            lock: Mutex::new(()),
        }
    }

    /// 同一路径在本进程里共用一个实例：引擎重建时新旧记录线程经同一把锁串行，压缩不会吞掉另一方刚追加的行。
    pub fn shared(path: PathBuf) -> Arc<TransferLog> {
        static ALL: Mutex<Vec<(PathBuf, Weak<TransferLog>)>> = Mutex::new(Vec::new());
        let mut all = ALL.lock().unwrap_or_else(|e| e.into_inner());
        all.retain(|(_, w)| w.strong_count() > 0);
        if let Some(l) = all
            .iter()
            .find(|(p, _)| *p == path)
            .and_then(|(_, w)| w.upgrade())
        {
            return l;
        }
        let l = Arc::new(TransferLog::open(path.clone()));
        all.push((path, Arc::downgrade(&l)));
        l
    }

    /// 追加一行。上一行若是崩溃留下的半截（无换行），先补换行，免得新行跟着坏掉。
    pub fn append(&self, r: &TransferRecord) -> io::Result<()> {
        let _g = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(dir) = self.path.parent() {
            fs::create_dir_all(dir)?;
        }
        let mut line = serde_json::to_string(r).map_err(io::Error::other)?;
        line.push('\n');
        let mut f = OpenOptions::new()
            .read(true)
            .append(true)
            .create(true)
            .open(&self.path)?;
        if f.metadata()?.len() > 0 {
            let mut last = [0u8; 1];
            f.seek(SeekFrom::End(-1))?;
            f.read_exact(&mut last)?;
            if last[0] != b'\n' {
                line.insert(0, '\n');
            }
        }
        f.write_all(line.as_bytes())
    }

    /// 有效条目，最新在前。读不到文件视为空。
    pub fn list(&self, now_ms: u64) -> Vec<TransferRecord> {
        let text = match fs::read(&self.path) {
            Ok(b) => String::from_utf8_lossy(&b).into_owned(),
            Err(_) => return Vec::new(),
        };
        valid(&text, now_ms)
    }

    /// 重写文件只留有效条目（旧的在前，便于继续追加），临时文件 + 改名原子替换。
    pub fn compact(&self, now_ms: u64) -> io::Result<()> {
        let _g = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        let text = match fs::read(&self.path) {
            Ok(b) => String::from_utf8_lossy(&b).into_owned(),
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(e),
        };
        let mut out = String::new();
        for r in valid(&text, now_ms).iter().rev() {
            out.push_str(&serde_json::to_string(r).map_err(io::Error::other)?);
            out.push('\n');
        }
        let tmp = crate::fsutil::tmp_sibling(&self.path, ".tmp");
        let res = fs::write(&tmp, out).and_then(|()| fs::rename(&tmp, &self.path));
        if res.is_err() {
            let _ = fs::remove_file(&tmp);
        }
        res
    }
}

impl TransferLog {
    /// 清除已结束（完成、拒绝、取消、失败）的条目，只留待确认与进行中的（按每个 id 的最后一行判断）；
    /// 过期、损坏的行一并去掉。回清掉的已结束条目数：按 id 计（同一 id 的多行算一条），
    /// 过期、损坏、超出条数上限而顺带去掉的不计。
    pub fn clear_ended(&self, now_ms: u64) -> io::Result<usize> {
        let _g = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        let text = match fs::read(&self.path) {
            Ok(b) => String::from_utf8_lossy(&b).into_owned(),
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(0),
            Err(e) => return Err(e),
        };
        let all = valid(&text, now_ms);
        let keep: Vec<&TransferRecord> = all.iter().filter(|r| !is_ended(r.state)).collect();
        let mut out = String::new();
        for r in keep.iter().rev() {
            out.push_str(&serde_json::to_string(r).map_err(io::Error::other)?);
            out.push('\n');
        }
        let tmp = crate::fsutil::tmp_sibling(&self.path, ".tmp");
        let res = fs::write(&tmp, out).and_then(|()| fs::rename(&tmp, &self.path));
        if res.is_err() {
            let _ = fs::remove_file(&tmp);
        }
        res.map(|()| all.iter().filter(|r| is_ended(r.state)).count())
    }
}

/// 已结束（不再变化）的状态。
pub fn is_ended(s: TransferState) -> bool {
    !matches!(s, TransferState::Pending | TransferState::Active)
}

/// 解析、按 id 去重（后写的为准）、去过期、按时间新到旧、截前 MAX_RECORDS 条。
fn valid(text: &str, now_ms: u64) -> Vec<TransferRecord> {
    let mut by_id: HashMap<String, (usize, TransferRecord)> = HashMap::new();
    for (i, line) in text.lines().enumerate() {
        let Ok(r) = serde_json::from_str::<TransferRecord>(line) else {
            continue;
        };
        if now_ms.saturating_sub(r.ts) > MAX_AGE_MS {
            continue;
        }
        by_id.insert(r.id.clone(), (i, r));
    }
    let mut v: Vec<_> = by_id.into_values().collect();
    // 时间相同按写入先后
    v.sort_by_key(|a| std::cmp::Reverse((a.1.ts, a.0)));
    v.truncate(MAX_RECORDS);
    v.into_iter().map(|(_, r)| r).collect()
}

#[cfg(test)]
#[path = "record_tests.rs"]
mod tests;
