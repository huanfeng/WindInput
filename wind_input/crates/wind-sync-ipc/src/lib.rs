// SPDX-License-Identifier: MPL-2.0
//! core 与同步进程（`wind_input_sync`）之间的匿名管道协议（设计 `docs/design/data-sync.md` §3.2、§3.3）。
//!
//! 只有类型与帧读写：4 字节大端长度 + JSON。core 依赖本 crate，因此**不得**引入网络 / 加密依赖。
//! 机密（同步密钥、S3 secret）不在 [`SyncSettings`] 里，只经 [`Op::SetSecret`] 等命令单向流向同步进程。

use std::io::{self, Read, Write};

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// 单帧上限。命令参数只有几个字符串，超过即视为对端出错。
pub const MAX_FRAME: usize = 4 * 1024 * 1024;

/// 存储后端：WebDAV、S3 兼容存储、官方同步，或本版本不认识的类型。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Backend {
    Webdav {
        url: String,
        user: String,
    },
    S3 {
        endpoint: String,
        #[serde(default)]
        region: String,
        bucket: String,
        #[serde(default)]
        prefix: String,
        access_key_id: String,
        #[serde(default)]
        path_style: bool,
    },
    /// 官方同步：设备令牌放在机密里，这里只存账号。
    Official {
        /// 账号号（服务端 `user.id`）；缺省为空，由 [`SyncSettings::validate`] 报未登录。
        #[serde(default)]
        account_id: String,
        /// 显示用的打码邮箱。
        #[serde(default)]
        account: String,
    },
    /// 本版本不认识的存储类型（更新版本写下的）。不能同步、不能写盘，只能重新配置或清除。
    #[serde(other)]
    Unknown,
}

/// 遇到 [`Backend::Unknown`] 时的说明，设置校验、同步状态与命令错误共用。
pub const BACKEND_UNKNOWN: &str = "这种存储类型需要更新版本的清风输入法，请升级，或重新配置存储";

/// 配置文本解析错误的原文。命令错误只有字符串通道：`import_link` 等失败时界面按这几个常量**整串比对**
/// 区分（`inspect_link` 另回 `error_code`）。
pub const LINK_ERR_BROKEN: &str = "配置文本不完整或已损坏，请重新复制完整内容";
pub const LINK_ERR_NEED_PASSPHRASE: &str = "这段配置文本设了口令，请输入口令";
pub const LINK_ERR_BAD_PASSPHRASE: &str = "口令不对";
pub const LINK_ERR_TOO_NEW: &str = "配置文本来自更新版本的清风输入法，请先升级本机";
/// 官方同步令牌失效时 `Auth` 的固定文案；界面整串比对后引导重新登录。
pub const RELOGIN: &str = "登录已失效，请重新登录";
/// 官方同步安卓授权回跳地址；清单文件与设置端按它认回跳。
pub const APP_REDIRECT: &str = "com.windinput.ime:/oauth/callback";
/// 配置文本属于另一个账号（官方同步）。
pub const LINK_ERR_OTHER_ACCOUNT: &str = "配置文本属于另一个账号";
/// 导入官方同步的配置文本前需要先登录对应账号。
pub const LINK_NEED_LOGIN: &str = "请先登录配置文本里的清风账号";
/// 官方同步存储还没有登录账号时的校验文案。
pub const NEED_LOGIN: &str = "请先登录清风账号";
/// 宿主等 `import_link` 回执超时：同步进程可能仍在导入，结束后会改写设置与状态。不是失败，界面整串比对后提示刷新。
pub const LINK_IMPORT_UNKNOWN: &str = "导入仍在进行，结果未知，请稍后刷新同步状态";
/// 导入已成功但宿主读不出设置文件：错误为 `"{LINK_IMPORT_ADOPT_FAILED}：<原因>"`。
pub const LINK_IMPORT_ADOPT_FAILED: &str = "配置已导入，但读取同步设置失败";
/// 导入进行中宿主拒绝改配置的命令与改设置：排在导入后面的旧设置会把新密码丢掉。
pub const LINK_IMPORT_BUSY: &str = "正在导入配置文本，请稍后";

/// 清除同步配置进行中，宿主拒绝其他命令与改设置：排在清除后面的旧设置会把配置写回来。
pub const CLEAR_BUSY: &str = "正在清除同步配置，请稍后";
/// 宿主等 `clear_config` 回执超时：同步进程可能仍在清除（如等钥匙串授权），结束后宿主再按磁盘采用。界面整串比对后提示刷新。
pub const CLEAR_UNKNOWN: &str = "清除仍在进行，结果未知，请稍后刷新同步状态";

/// 导入进行中仍可执行的命令（只读）。
pub fn allowed_while_importing(op: Op) -> bool {
    matches!(
        op,
        Op::ExportKey | Op::ExportLink | Op::InspectLink | Op::ListDevices
    )
}

/// 同步设置文件名，位于同步状态目录下。
pub const SETTINGS_FILE: &str = "settings.toml";
/// 互传记录文件名（同步状态目录下，JSONL，同一 id 末行为准）：服务端在同步进程退出时据此判断哪些已有结局。
pub const TRANSFER_LOG_FILE: &str = "transfer-log.jsonl";
pub const DEFAULT_INTERVAL_MIN: u32 = 15;
pub const MAX_INTERVAL_MIN: u32 = 24 * 60;
/// 设备名的字符数上限。
pub const MAX_DEVICE_NAME_CHARS: usize = 64;

fn default_interval() -> u32 {
    DEFAULT_INTERVAL_MIN
}

fn on() -> bool {
    true
}

/// 同步方式：什么时候自动跑一轮。三档都响应「立即同步」。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SyncMode {
    /// 本机文件变化后很快同步，另按间隔定时、启动后与改设置后也会同步。
    Realtime,
    /// 只在手动点击时同步：不定时、不监听文件、不在启动或改设置后自动跑，失败也不自动重试。
    Manual,
    /// 只按间隔定时（含启动后、改设置后的首轮），不因文件变化触发。
    /// 兜底变体：不认识的值也落到这里，不让整份设置解析失败。
    #[default]
    #[serde(other)]
    Periodic,
}

impl SyncMode {
    fn is_default(&self) -> bool {
        *self == SyncMode::default()
    }

    /// 本机文件变化是否触发同步。
    pub fn watches_files(self) -> bool {
        self == SyncMode::Realtime
    }

    /// 是否按时间自行调度（定时、启动后、改设置后、失败重试）。
    pub fn schedules(self) -> bool {
        self != SyncMode::Manual
    }
}

/// 同步内容开关：各类内容是否参与同步，缺省全开。
///
/// 前三项管学习类数据；后三项管体量大的资源类文件，关闭即整类退出同步（本机文件保留，远端对象原样留给其他设备）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SyncContent {
    /// 学习数据（用户词频、造词等）。
    #[serde(default = "on")]
    pub learned: bool,
    /// 补全数据。
    #[serde(default = "on")]
    pub completion: bool,
    /// 输入统计。
    #[serde(default = "on")]
    pub stats: bool,
    /// 主题：`themes/` 与移动端 `mobile/skins/`。
    #[serde(default = "on")]
    pub themes: bool,
    /// 扩展：`extensions/`（含扩展本体的可执行文件）。
    #[serde(default = "on")]
    pub extensions: bool,
    /// 方案：`schemas/`。
    #[serde(default = "on")]
    pub schemas: bool,
}

impl Default for SyncContent {
    fn default() -> Self {
        SyncContent {
            learned: true,
            completion: true,
            stats: true,
            themes: true,
            extensions: true,
            schemas: true,
        }
    }
}

impl SyncContent {
    /// 学习类三项是否有任一开启（决定学习数据轮要不要跑）。
    pub fn any_learn(&self) -> bool {
        self.learned || self.completion || self.stats
    }

    /// 被关闭的资源类对应的用户目录相对路径前缀，同步引擎当范围外处理。
    pub fn skip_prefixes(&self) -> Vec<String> {
        let mut v = Vec::new();
        if !self.themes {
            v.extend(["themes".to_string(), "mobile/skins".to_string()]);
        }
        if !self.extensions {
            v.push("extensions".to_string());
        }
        if !self.schemas {
            v.push("schemas".to_string());
        }
        v
    }

    fn is_all_on(&self) -> bool {
        *self == SyncContent::default()
    }
}

/// 收到同步剪贴板时的提示。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ClipNotify {
    /// 只提示来源。
    Brief,
    /// 不提示。
    Off,
    /// 提示来源并说明去哪儿取（兜底变体：不认识的值也落到这里）。
    #[default]
    #[serde(other)]
    Full,
}

impl ClipNotify {
    fn is_default(&self) -> bool {
        *self == ClipNotify::default()
    }
}

/// 单张图片上限（MB）的出厂值。
pub const CLIP_IMAGE_DEFAULT_MB: u32 = 50;
/// 手机上单张图片上限的封顶值：整张图在 Rust、UniFFI 回调与 Java 堆里各有一份，再大容易 OOM。
/// 设置里更大的值（比如从电脑导入）在手机上按它算。
pub const CLIP_IMAGE_MOBILE_MAX_MB: u32 = 50;
/// 单张图片上限（MB）可设的最大值，也是协议上接受的预告大小上限（原图分块传，不受单帧上限约束）。
pub const CLIP_IMAGE_MAX_MB: u32 = 200;
const CLIP_IMAGE_MIN_MB: u32 = 1;

fn default_image_max_mb() -> u32 {
    CLIP_IMAGE_DEFAULT_MB
}

fn is_default_image_max_mb(v: &u32) -> bool {
    *v == CLIP_IMAGE_DEFAULT_MB
}

fn default_true() -> bool {
    true
}

fn is_true(v: &bool) -> bool {
    *v
}

fn clamp_image_mb(v: i64) -> u32 {
    v.clamp(CLIP_IMAGE_MIN_MB as i64, CLIP_IMAGE_MAX_MB as i64) as u32
}

/// 读入时把越界的单张上限夹到 1..=200，不让整份设置解析失败；不是数字时用出厂值。
fn de_image_max_mb<'de, D: serde::Deserializer<'de>>(d: D) -> Result<u32, D::Error> {
    let v = Value::deserialize(d)?;
    Ok(match v.as_i64() {
        Some(n) => clamp_image_mb(n),
        None => match v.as_f64() {
            Some(f) if f.is_finite() => clamp_image_mb(f as i64),
            _ => CLIP_IMAGE_DEFAULT_MB,
        },
    })
}

/// 互传文件功能的开发期开关（cargo feature `any-file`，默认关）；关闭时第二步的文件传输行为一律不出现。
pub const ANY_FILE: bool = cfg!(feature = "any-file");

/// 自动接收上限（MB）的默认值。
pub const CLIP_AUTO_ACCEPT_DEFAULT_MB: u32 = 20;
/// 单文件上限（MB）的默认值，也是可设的最大值。
pub const CLIP_FILE_MAX_DEFAULT_MB: u32 = 2048;
const CLIP_FILE_MB_MIN: u32 = 1;
const CLIP_FILE_MB_MAX: u32 = 2048;

fn clamp_file_mb(v: i64) -> u32 {
    v.clamp(CLIP_FILE_MB_MIN as i64, CLIP_FILE_MB_MAX as i64) as u32
}

fn default_auto_accept_mb() -> u32 {
    CLIP_AUTO_ACCEPT_DEFAULT_MB
}

fn is_default_auto_accept_mb(v: &u32) -> bool {
    *v == CLIP_AUTO_ACCEPT_DEFAULT_MB
}

fn default_file_max_mb() -> u32 {
    CLIP_FILE_MAX_DEFAULT_MB
}

fn is_default_file_max_mb(v: &u32) -> bool {
    *v == CLIP_FILE_MAX_DEFAULT_MB
}

/// 读入时把越界值夹到 1..=2048；不是数字时用 `default`。
fn de_file_mb<'de, D: serde::Deserializer<'de>>(d: D, default: u32) -> Result<u32, D::Error> {
    let v = Value::deserialize(d)?;
    Ok(match v.as_i64() {
        Some(n) => clamp_file_mb(n),
        None => match v.as_f64() {
            Some(f) if f.is_finite() => clamp_file_mb(f as i64),
            _ => default,
        },
    })
}

fn de_auto_accept_mb<'de, D: serde::Deserializer<'de>>(d: D) -> Result<u32, D::Error> {
    de_file_mb(d, CLIP_AUTO_ACCEPT_DEFAULT_MB)
}

fn de_file_max_mb<'de, D: serde::Deserializer<'de>>(d: D) -> Result<u32, D::Error> {
    de_file_mb(d, CLIP_FILE_MAX_DEFAULT_MB)
}

/// 取一张图的总时限：30 秒起，按 512 KiB/s 随大小放宽，封顶 [`CLIP_FETCH_MAX`]。
pub fn clip_fetch_deadline(size: u64) -> std::time::Duration {
    let secs = 30 + size / (512 * 1024);
    std::time::Duration::from_secs(secs).min(CLIP_FETCH_MAX)
}

/// 取图总时限的上限（10 分钟）。等回执的外层超时须长于它，内层时限到了就不再写剪贴板。
pub const CLIP_FETCH_MAX: std::time::Duration = std::time::Duration::from_secs(600);

/// 设备互联设置（局域网，设计稿 sync-clipboard.md）。默认全关。
///
/// 三层开关：`enabled` 是「设备互联」总开关（引擎、发现、配对），其下 `text`（同步剪贴板）与
/// `files`（文件互传）各管一类功能。总开关关着时两个子开关都不起作用。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ClipSettings {
    /// 设备互联总开关。
    pub enabled: bool,
    /// 同步剪贴板（文字与图片的收发）；缺省开，开着时不写出。只在总开关开着时生效。
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub text: bool,
    /// 文件互传（「发送到」、发送与接收文件）；缺省开，开着时不写出。只在总开关开着时生效。
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub files: bool,
    /// 收到内容后自动写入系统剪贴板。
    pub auto_write: bool,
    /// 同步图片（仅局域网、按需拉取）。
    pub images: bool,
    /// 收到时的提示；缺省为完整提示，不写出。
    #[serde(skip_serializing_if = "ClipNotify::is_default")]
    pub notify: ClipNotify,
    /// 单张图片上限（MB，1..=200）；缺省 50，不写出。
    #[serde(
        default = "default_image_max_mb",
        deserialize_with = "de_image_max_mb",
        skip_serializing_if = "is_default_image_max_mb"
    )]
    pub image_max_mb: u32,
    /// 互传接收目录；空 = 默认目录（docs/design/sync-transfer.md §4），空时不写出。
    #[serde(skip_serializing_if = "String::is_empty")]
    pub recv_dir: String,
    /// 不超过它的文件自动接收（MB，1..=2048）；缺省 20，不写出。
    #[serde(
        default = "default_auto_accept_mb",
        deserialize_with = "de_auto_accept_mb",
        skip_serializing_if = "is_default_auto_accept_mb"
    )]
    pub auto_accept_mb: u32,
    /// 单文件上限（MB，1..=2048）；缺省 2048，不写出。
    #[serde(
        default = "default_file_max_mb",
        deserialize_with = "de_file_max_mb",
        skip_serializing_if = "is_default_file_max_mb"
    )]
    pub file_max_mb: u32,
}

impl Default for ClipSettings {
    fn default() -> Self {
        ClipSettings {
            enabled: false,
            text: true,
            files: true,
            auto_write: false,
            images: false,
            notify: ClipNotify::default(),
            image_max_mb: CLIP_IMAGE_DEFAULT_MB,
            recv_dir: String::new(),
            auto_accept_mb: CLIP_AUTO_ACCEPT_DEFAULT_MB,
            file_max_mb: CLIP_FILE_MAX_DEFAULT_MB,
        }
    }
}

impl ClipSettings {
    fn is_default(&self) -> bool {
        *self == ClipSettings::default()
    }

    /// 同步剪贴板此刻在工作：总开关与「同步剪贴板」都开着。
    pub fn text_active(&self) -> bool {
        self.enabled && self.text
    }

    /// 文件互传此刻在工作：总开关与「文件互传」都开着。
    pub fn files_active(&self) -> bool {
        self.enabled && self.files
    }

    /// 单张图片上限（字节）；越界的值按 1..=200 MB 夹住。
    pub fn image_limit(&self) -> usize {
        clamp_image_mb(self.image_max_mb as i64) as usize * 1024 * 1024
    }
}

/// 同步设置（设备本地，不进 config.toml）。**不含任何密码 / secret。**
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SyncSettings {
    pub enabled: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub backend: Option<Backend>,
    #[serde(default = "default_interval")]
    pub interval_min: u32,
    /// 同步方式；缺省（含旧配置、不认识的值）为定时，缺省时不写出。
    #[serde(skip_serializing_if = "SyncMode::is_default")]
    pub mode: SyncMode,
    /// 本机在设备名册里的名字；空则由同步进程取主机名。不随同步传播。
    pub device_name: String,
    /// 不校验存储服务的 HTTPS 证书（自建服务用自签名证书时由用户显式打开）。
    /// 不算换存储：切换它不影响已保存的密码。
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub skip_cert_verify: bool,
    /// 同步哪些内容；全开时不写出。
    #[serde(skip_serializing_if = "SyncContent::is_all_on")]
    pub content: SyncContent,
    /// 剪贴板同步；全关时不写出。
    #[serde(skip_serializing_if = "ClipSettings::is_default")]
    pub clip: ClipSettings,
}

impl Default for SyncSettings {
    fn default() -> Self {
        SyncSettings {
            enabled: false,
            backend: None,
            interval_min: DEFAULT_INTERVAL_MIN,
            mode: SyncMode::default(),
            device_name: String::new(),
            skip_cert_verify: false,
            content: SyncContent::default(),
            clip: ClipSettings::default(),
        }
    }
}

/// 存储地址的规范写法：去掉首尾空白与末尾的 `/`。同一存储位置只有一种写法，存储指纹才不会因多一个斜杠而变。
pub fn normalize_url(url: &str) -> String {
    url.trim().trim_end_matches('/').to_string()
}

impl SyncSettings {
    /// 写盘前规范化：存储地址（见 [`normalize_url`]）；只开剪贴板、没有存储时「启用」（文件同步）
    /// 规范为关——留着会卡在关掉剪贴板后校验不过、改不回来的状态。剪贴板也关着时不动，照常由
    /// [`Self::validate`] 报「须先配置存储」。
    pub fn normalize(&mut self) {
        if self.backend.is_none() && self.clip.enabled {
            self.enabled = false;
        }
        self.clip.image_max_mb = clamp_image_mb(self.clip.image_max_mb as i64);
        self.clip.auto_accept_mb = clamp_file_mb(self.clip.auto_accept_mb as i64);
        self.clip.file_max_mb = clamp_file_mb(self.clip.file_max_mb as i64);
        match &mut self.backend {
            Some(Backend::Webdav { url, .. }) => *url = normalize_url(url),
            Some(Backend::S3 { endpoint, .. }) => *endpoint = normalize_url(endpoint),
            Some(Backend::Official { .. } | Backend::Unknown) | None => {}
        }
    }

    /// 文件同步开着：已启用且配了存储。
    pub fn files_enabled(&self) -> bool {
        self.enabled && self.backend.is_some()
    }

    /// 剪贴板同步开着（不依赖存储）。
    pub fn clip_active(&self) -> bool {
        self.clip.enabled
    }

    /// 存储类型是本版本不认识的。
    pub fn backend_unknown(&self) -> bool {
        matches!(self.backend, Some(Backend::Unknown))
    }

    /// 能否用本设置替换 `old`：旧设置是未知存储类型时，只有换成认识的存储（重新配置）才行，
    /// 只改间隔、设备名等会把未知存储的参数丢掉。清除走 `clear_config`，不经这里。
    pub fn check_replaces(&self, old: &SyncSettings) -> Result<(), String> {
        if old.backend_unknown() && self.backend.is_none() {
            return Err(BACKEND_UNKNOWN.into());
        }
        Ok(())
    }

    /// 写盘 / 下发前的校验。未启用时只检查已填的部分，允许半成品先存下来。
    pub fn validate(&self) -> Result<(), String> {
        if !(1..=MAX_INTERVAL_MIN).contains(&self.interval_min) {
            return Err(format!("同步间隔须在 1 到 {MAX_INTERVAL_MIN} 分钟之间"));
        }
        if self.device_name.chars().count() > MAX_DEVICE_NAME_CHARS {
            return Err(format!("设备名不能超过 {MAX_DEVICE_NAME_CHARS} 个字符"));
        }
        match &self.backend {
            None if self.enabled => {
                return Err("启用同步前须先配置存储后端".into());
            }
            None => {}
            Some(Backend::Unknown) => return Err(BACKEND_UNKNOWN.into()),
            Some(Backend::Webdav { url, .. }) => {
                let u = url.trim();
                if u.is_empty() {
                    return Err("WebDAV 地址不能为空".into());
                }
                if !(u.starts_with("http://") || u.starts_with("https://")) {
                    return Err("WebDAV 地址须以 http:// 或 https:// 开头".into());
                }
                check_url("WebDAV 地址", u)?;
            }
            Some(Backend::S3 {
                endpoint,
                bucket,
                access_key_id,
                ..
            }) => {
                if endpoint.trim().is_empty() {
                    return Err("S3 endpoint 不能为空".into());
                }
                check_url("S3 endpoint", endpoint.trim())?;
                if bucket.trim().is_empty() {
                    return Err("S3 bucket 不能为空".into());
                }
                if access_key_id.trim().is_empty() {
                    return Err("S3 access key id 不能为空".into());
                }
            }
            Some(Backend::Official { account_id, .. }) if account_id.trim().is_empty() => {
                return Err(NEED_LOGIN.into());
            }
            Some(Backend::Official { .. }) => {}
        }
        Ok(())
    }
}

/// 取 URL 的 authority（scheme 之后到首个 `/ ? #` 之前）。没有 scheme 返回 None。
fn authority(url: &str) -> Option<(&str, &str)> {
    let (scheme, rest) = url.split_once("://")?;
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    Some((scheme, &rest[..end]))
}

/// authority 里的主机部分（去端口、去 IPv6 方括号）。
fn host_of(auth: &str) -> &str {
    if let Some(r) = auth.strip_prefix('[') {
        return r.split(']').next().unwrap_or("");
    }
    auth.rsplit_once(':').map_or(auth, |(h, _)| h)
}

/// 本机或私网地址（明文 http 只允许发往这里）。
fn is_local_host(host: &str) -> bool {
    use std::net::IpAddr;
    let h = host.to_ascii_lowercase();
    if h == "localhost" {
        return true;
    }
    match h.parse::<IpAddr>() {
        Ok(IpAddr::V4(a)) => a.is_loopback() || a.is_private() || a.is_link_local(),
        Ok(IpAddr::V6(a)) => {
            let seg0 = a.segments()[0];
            a.is_loopback() || (seg0 & 0xfe00) == 0xfc00 || (seg0 & 0xffc0) == 0xfe80
        }
        Err(_) => false,
    }
}

/// 存储地址的安全检查：不得带 `user:pass@`（凭据只走机密存储）；明文 http 只允许本机 / 私网。
fn check_url(label: &str, url: &str) -> Result<(), String> {
    let Some((scheme, auth)) = authority(url) else {
        return Ok(()); // 缺 scheme 等由各自的格式检查报
    };
    if auth.contains('@') {
        return Err(format!(
            "{label}不能在地址里写用户名或密码（user:pass@），请分开填写"
        ));
    }
    if scheme.eq_ignore_ascii_case("http") && !is_local_host(host_of(auth)) {
        return Err(format!(
            "{label}使用明文 http 会泄露凭据，请改用 https（仅本机或私网地址允许 http）"
        ));
    }
    Ok(())
}

/// 读设置文件（TOML）。文件不存在 = 默认值；读不了或解析失败返回错误文案（调用方决定是否降级为默认值）。
pub fn load_settings_file(path: &std::path::Path) -> Result<SyncSettings, String> {
    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(SyncSettings::default()),
        Err(e) => return Err(format!("读取同步设置 {} 失败: {e}", path.display())),
    };
    toml::from_str(&text).map_err(|e| format!("同步设置 {} 解析失败: {e}", path.display()))
}

/// 同目录临时文件 + fsync + rename：写一半或断电都不会留下半个文件。
pub fn write_file_atomic(path: &std::path::Path, bytes: &[u8]) -> Result<(), String> {
    use std::io::Write;
    let dir = path.parent().ok_or("路径无父目录")?;
    std::fs::create_dir_all(dir).map_err(|e| format!("创建 {} 失败: {e}", dir.display()))?;
    let tmp = path.with_extension("tmp");
    let r = std::fs::File::create(&tmp)
        .and_then(|mut f| f.write_all(bytes).and_then(|()| f.sync_all()))
        .map_err(|e| format!("写 {} 失败: {e}", tmp.display()))
        .and_then(|()| {
            std::fs::rename(&tmp, path).map_err(|e| format!("替换 {} 失败: {e}", path.display()))
        });
    if r.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    r
}

/// 写设置文件。未知存储类型拒写：写出去就丢了原来的存储参数。
pub fn save_settings_file(path: &std::path::Path, s: &SyncSettings) -> Result<(), String> {
    if s.backend_unknown() {
        return Err(BACKEND_UNKNOWN.into());
    }
    let text = toml::to_string_pretty(s).map_err(|e| format!("序列化同步设置失败: {e}"))?;
    write_file_atomic(path, text.as_bytes())
}

/// 设置端经 `sync.command` 发起的操作。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Op {
    SyncNow,
    TestConnection,
    /// 远端还没有同步库时生成同步密钥并建库，回 `{ok, key}`；可带 `{key}` 用指定的密钥（弱密钥拒绝）。
    CreateKey,
    /// 本机直接设置用户指定的同步密钥：`{key, confirm?}`，回 `{ok, same}`；锁定态拒绝，互联圈内需 `confirm`。
    SetKey,
    /// 无存储时在本机生成同步密钥（剪贴板同步用）；已有密钥则原样返回，回 `{device, key_check}`。
    CreateKeyLocal,
    /// 粘贴同步密钥加入已有的同步库：`{key}`。
    ImportKey,
    ExportKey,
    /// 清空远端重建：`{confirm: true, key?}`，`key` 指定新密钥，否则随机生成；回 `{ok, key}`。
    ResetRemote,
    SetSecret,
    /// 确认大批量删除（同步因护栏停止后）：下一轮放行一次。
    ConfirmMassDelete,
    /// 列出同步库里的设备（设备名册）。
    ListDevices,
    /// 移除某个设备的远端数据（清单与设备信息），不能是本机；需 `confirm: true`。
    RemoveDevice,
    /// 改本机设备号：`{id}`。
    RenameDevice,
    /// 改本机所在组的组名：`{name}`。
    SetGroupName,
    /// 加入设备组：`{group, mode: "theirs" | "mine"}`，theirs 用组的设置覆盖本机。
    JoinGroup,
    /// 退出当前组，以本机设置新建单机组：`{name?}`。
    LeaveGroup,
    /// 认领已有设备（沿用它的号与组，用组的设置覆盖本机）：`{dev}`。
    ClaimDevice,
    /// 加入同步后确认身份：以当前设备号新建单机组。
    ConfirmIdentity,
    /// 清除已移除设备留在远端的学习数据：`{device}`，须不在名册里。
    PurgeDevice,
    /// 立即重算远端空间占用（后台进行，结果见 [`Status::usage`]）；官方同步直接取服务端用量。
    RefreshUsage,
    /// 导出配置文本：`{passphrase?}`（非空时至少 8 个字符），回 `{link, encrypted}`。须已配置存储、
    /// 存有密码且同步密钥已在当前存储核对通过。
    ExportLink,
    /// 导入配置文本：`{link, passphrase?}`，回 `{ok, settings}`。连上存储并核对密钥后才改本机
    /// （设置文件由同步进程写好，宿主不论成败都重读设置文件）；之后待确认身份，同粘贴密钥。
    ImportLink,
    /// 只解析配置文本、不连接：`{link, passphrase?}`，回 `{encrypted, backend, skip_cert_verify}`
    /// （`backend` 与 [`SyncSettings::backend`] 同构，不含密码与密钥），导入前给用户确认。
    /// 解析失败也是正常回执：`{error_code, error, encrypted?}`，码为 `broken` / `need_passphrase` /
    /// `bad_passphrase` / `too_new`；能解析但过不了设置校验时为 `invalid_settings`（同时带 backend，
    /// 地址里内嵌的账号密码遮成 `***@`）。
    InspectLink,
    /// 清除本机同步配置：`{confirm: true}`，回 `{ok: true}`。删掉同步设置文件、存储密码与同步密钥、
    /// 同步状态目录（设备号、文件清单、组与身份等；学习数据基线保留），回到从未配置的样子；不动本机用户数据与远端。
    /// 机密删不掉时什么都不删、回错误。宿主等回执超时回 [`CLEAR_UNKNOWN`]。
    /// 同步进行中回「正在同步」、导入配置文本进行中回 [`LINK_IMPORT_BUSY`]，都不清。
    ClearConfig,
    /// 处理一份冲突副本：`{path, action}`，`path` 是冲突副本的用户目录相对路径（取自状态里的
    /// `conflict_paths`），`action` 为 `keep_current`（保留当前文件、删掉副本）或 `use_copy`
    /// （用副本内容覆盖当前文件，随后删掉副本；覆盖后的内容照常作为本机改动参与下一轮）。回 `{ok, conflicts}`。
    ResolveConflict,
    /// 登录清风账号（官方同步）：`{method: "browser" | "device" | "app", expect_account?}`，
    /// 回执带这次登录的 `id`，进度与结果见 [`Status::login`]（`id` 相同的那份）。
    LoginStart,
    /// 安卓回跳：`{url}`，只在 `app` 方式的登录里有效。
    LoginCallback,
    /// 取消进行中的登录。
    LoginCancel,
    /// 打开配对窗口（发码端，须已有同步密钥）：回 `{code, expires_in}`。同时只开一个，再开即换新码；
    /// 码 5 分钟有效、一次有效、最多错 3 次，用掉或作废后窗口自动关闭（见 `clip_peers` 的 `window`）。
    PairOpen,
    /// 关闭配对窗口；没开也回成功。
    PairClose,
    /// 凭配对码加入（新设备）：`{code, peer}`，`peer` 为 `clip_peers` 回的 `pairing` 里的设备号
    /// （地址由同步进程按发现结果解析，界面不经手 IP）。回 `{ok, host_device, key_check}`。
    PairJoin,
    /// 局域网设备：回 `{peers: [{dev, key, text, files, compat}], pairing: [{dev}], window}`。`peers` 为同圈在线设备
    /// （`key` 为实例号，设备号撞了时 `transfer_send` 的 `peer` 传它）。`text` / `files` 是对方当前收不收
    /// 文字与图片 / 文件互传（取自它的公告与握手，被它的拒收回执纠正过），`compat` 为 false 表示与本机版本硬不兼容、
    /// 需升级清风输入法，此时 `text` / `files` 都为 false；硬不兼容的设备也在列表里。读端对缺这三个字段
    /// （旧版同步进程的回复）按 `text = true`、`files = true`、`compat = true` 处理。
    /// `pairing` 为正开着配对窗口的设备（首次调用起开始浏览，稍后再取才有结果），
    /// `window` 为本机配对窗口 `{state: "open"|"paired"|"exhausted"|"expired"|"closed", attempts_left}`，没开过为 null。
    ClipPeers,
    /// 用户点选了同步来的图片：`{id}`（[`FromSync::ClipImageOffer`] 的 id）。同步进程向来源设备取原图、
    /// 写进系统剪贴板图片，回 `{ok, size}`；不在线、已过期、超限等回错误。从不自动发起。
    ClipFetchImage,
    /// 接受待确认的文件传输：`{id}`。需启用 [`ANY_FILE`]，否则回「未启用」。
    TransferAccept,
    /// 拒绝待确认的文件传输：`{id}`。
    TransferReject,
    /// 取消进行中的传输：`{id}`。
    TransferCancel,
    /// 传输记录，最近在前，回记录数组。
    TransferList,
    /// 向同圈设备发送文件：`{peer, path}`，`peer` 为实例号（`clip_peers` 的 `key`）或设备号（撞号时须用实例号），
    /// `path` 为本机文件的绝对路径；回 `{id}`。
    TransferSend,
    /// 清除已结束（完成、拒绝、取消、失败）的传输记录，保留待确认与进行中的；无参数，回 `{removed}`。
    TransferClear,
}

impl Op {
    pub fn parse(s: &str) -> Option<Op> {
        serde_json::from_value(Value::String(s.to_string())).ok()
    }
}

/// core → 同步进程。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ToSync {
    /// 启动后的第一帧。`suffix` 是变体后缀（`_dev` 等），`userdata_dir` 用户目录，`state_dir` 同步状态目录。
    Hello {
        suffix: String,
        userdata_dir: String,
        state_dir: String,
        settings: SyncSettings,
        /// 绿色版：默认设备号加 `-portable`。
        #[serde(default)]
        portable: bool,
    },
    /// 设置变更。
    Settings(SyncSettings),
    Command {
        id: u64,
        op: Op,
        #[serde(default)]
        args: Value,
    },
    /// 回应同步进程的 [`FromSync::Request`]。
    Reply {
        id: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        result: Option<Value>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    Shutdown,
}

impl ToSync {
    pub fn reply(id: u64, r: Result<Value, String>) -> ToSync {
        match r {
            Ok(v) => ToSync::Reply {
                id,
                result: Some(v),
                error: None,
            },
            Err(e) => ToSync::Reply {
                id,
                result: None,
                error: Some(e),
            },
        }
    }
}

/// [`Status::conflict_paths`] 的条数上限。
pub const MAX_CONFLICT_PATHS: usize = 50;

/// 同步进程上报的状态。不带文件内容或路径以外的数据。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Status {
    /// `idle` / `syncing` / `error` / `disabled` 等，由同步进程定义，core 原样转述。
    pub phase: String,
    /// 上次成功同步的 Unix 秒。
    pub last_ok: Option<i64>,
    pub last_error: Option<String>,
    pub pending: u32,
    /// 本机相对上次同步有多少个文件改过或删了（还没同步出去）。实时模式不统计（改动很快就同步），恒为 0。
    pub local_changes: u32,
    pub conflicts: u32,
    /// 当前仍在本地的冲突副本（相对用户目录，`/` 分隔），新→旧，最多 [`MAX_CONFLICT_PATHS`] 条。
    pub conflict_paths: Vec<String>,
    /// 本机是否已有机密（凭据与密钥）。
    pub has_secret: bool,
    /// 本机已持有同步密钥（已生成或已粘贴加入）。
    pub joined: bool,
    /// 本机持有同步密钥（含没配存储时本地生成的、配对得来的）；`joined` 还要求在当前存储上核对过，
    /// 无存储时恒为假，判断「本机已有密钥」要看这个。
    pub has_key: bool,
    /// 本机所处的互通圈状态（设计 sync-clipboard.md §3）：`none` 没有密钥；`free` 本机生成、从没给过别的设备；
    /// `circle` 密钥已与别的设备共用（配对、导入、建库）；`locked` 文件同步开着，密钥是同步库的、不能被配对换掉。
    pub key_state: String,
    /// 互通圈号（6 位 hex，由密钥单向派生，见 `wind_lan::circle_id`）；没有密钥为空。
    pub circle: String,
    /// 本机设备号。
    pub device: String,
    /// 本机在名册里的显示名：设置里的设备名，为空时同步进程取的默认名（主机名 / 宿主给的设备名）。
    pub device_name: String,
    /// 名册里已有与本机同号的设备时（身份确认页）的建议默认项：`restore`（本机号由名字 / 主机名派生，
    /// 同号多半是本机重装）或 `new_device`（由型号派生或随机，同号是另一台设备，不得默认顶替）。
    pub same_id_default: String,
    /// 本机所在设备组号。
    pub group: String,
    pub group_name: String,
    /// 已加入同步库但尚未确认身份（恢复设备 / 加入组 / 新建独立组），确认前不同步。
    pub needs_identity: bool,
    /// 已结束的轮次数，每轮结束 +1（成败都算）。
    pub round: u64,
    /// 最近一轮的结果。
    pub last_round: Option<RoundStats>,
    /// 已移除（不在名册里）但远端仍有学习数据的设备号。
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub removed_with_data: Vec<String>,
    /// 远端空间占用的缓存；从未统计过（或换了同步库）为 None。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub usage: Option<Usage>,
    /// 正在统计空间占用。
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub usage_busy: bool,
    /// 最近一次统计失败的原因；成功后清空。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub usage_error: Option<String>,
    /// 官方同步的账号状态；存储不是官方同步或还没取到时为 None。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub official: Option<OfficialStatus>,
    /// 进行中或刚结束的登录。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub login: Option<LoginStatus>,
    /// 远端同步库的格式级别高于本机：需要更新程序（整轮停下，或只能接收其他设备的改动）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub update_notice: Option<String>,
}

/// 官方同步的账号状态（服务端口径），时间均为 Unix 秒。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct OfficialStatus {
    /// 打码邮箱。
    pub account: String,
    pub used: u64,
    pub quota: u64,
    /// `active` / `read_only` / `purged` / `none`。
    pub state: String,
    pub expires_at: Option<i64>,
    pub purge_at: Option<i64>,
    /// 账号管理页（续费、扩容）。
    pub manage_url: String,
    /// 取到这份状态的时间。
    pub checked_at: i64,
}

/// 登录进度。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct LoginStatus {
    /// 这次登录的编号，与 `login_start` 回执的 `id` 相同；界面只认与自己发起的那次相同的状态。
    pub id: u64,
    /// `waiting` / `ok` / `error`。
    pub state: String,
    /// `browser` / `device` / `app`。
    pub method: String,
    /// 浏览器方式的授权页。
    pub url: String,
    /// 设备码方式要用户输入的码与输入页。
    pub user_code: String,
    pub verification_uri: String,
    /// 本次登录的截止时间（Unix 秒）。
    pub expires_at: i64,
    /// 登录成功的账号。
    pub account_id: String,
    pub account: String,
    pub error: String,
}

/// [`status_view`] 里由宿主判定的字段：同步是否装了、开了、进程是否在跑、对外的阶段与错误。
pub struct StatusHost<'a> {
    pub installed: bool,
    pub enabled: bool,
    pub running: bool,
    pub phase: &'a str,
    pub last_error: Option<&'a str>,
}

/// 设置页的 `sync.status` 视图，桌面 RPC 与手机门面共用。可选字段的省略规则与 [`Status`] 的序列化一致。
pub fn status_view(st: &Status, host: &StatusHost) -> Value {
    let mut v = serde_json::json!({
        "installed": host.installed,
        "enabled": host.enabled,
        "running": host.running,
        "phase": host.phase,
        "last_ok": st.last_ok,
        "last_error": host.last_error,
        "pending": st.pending,
        "conflicts": st.conflicts,
        "conflict_paths": st.conflict_paths,
        "has_secret": st.has_secret,
        "joined": st.joined,
        "has_key": st.has_key,
        "key_state": st.key_state,
        "circle": st.circle,
        "device": st.device,
        "device_name": st.device_name,
        "same_id_default": st.same_id_default,
        "group": st.group,
        "group_name": st.group_name,
        "needs_identity": st.needs_identity,
    });
    if st.local_changes > 0 {
        v["local_changes"] = serde_json::json!(st.local_changes);
    }
    if !st.removed_with_data.is_empty() {
        v["removed_with_data"] = serde_json::json!(st.removed_with_data);
    }
    if let Some(u) = &st.usage {
        v["usage"] = serde_json::json!(u);
    }
    if st.usage_busy {
        v["usage_busy"] = Value::Bool(true);
    }
    if let Some(e) = &st.usage_error {
        v["usage_error"] = serde_json::json!(e);
    }
    if let Some(o) = &st.official {
        v["official"] = serde_json::json!(o);
    }
    if let Some(l) = &st.login {
        v["login"] = serde_json::json!(l);
    }
    if let Some(n) = &st.update_notice {
        v["update_notice"] = serde_json::json!(n);
    }
    v
}

/// 远端空间占用（设计 `docs/design/data-sync.md` §12），单位字节。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Usage {
    /// 统计完成的 Unix 秒。
    pub computed_at: i64,
    /// 同步根之内的合计。
    pub total: u64,
    /// 文件数据：各设备共用、按内容去重。
    pub blobs: u64,
    /// 其中已不被任何设备最新两代清单引用的旧版本；有清单解不开时无法确定，为 None。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub blobs_unreferenced: Option<u64>,
    /// 各设备的学习数据与打字统计，按设备号排序。
    pub devices: Vec<DeviceUsage>,
    /// 其余：`meta.json`、设备清单与设备信息，以及同步根下不认识的对象。
    pub other: u64,
    /// `blobs` 中仅由某资源类别引用的部分，用来看谁占空间；清单解不开时为 None。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resources: Option<ResourceUsage>,
    /// 服务端给出的用量与配额（WebDAV RFC 4331、官方服务的计费口径）；给不出为 None。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider: Option<ProviderUsage>,
}

/// 远端各资源类别（主题、扩展、方案）占的字节数。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ResourceUsage {
    pub themes: u64,
    pub extensions: u64,
    pub schemas: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DeviceUsage {
    pub id: String,
    pub learned: u64,
    pub stats: u64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ProviderUsage {
    /// 服务端口径的已用（WebDAV 只是同步目录的用量）。
    pub used: u64,
    /// 剩余可用；不限量或给不出为 None。
    pub available: Option<u64>,
    /// 总容量；只有能给出账户配额的服务（官方同步服务）才有。
    pub quota: Option<u64>,
}

/// 一轮同步的结果统计。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct RoundStats {
    pub ok: bool,
    pub downloaded: u32,
    pub uploaded: u32,
    /// 本轮产生的冲突副本数。
    pub conflicts: u32,
    pub error: Option<String>,
    /// 本轮由 `SyncNow` 或大批量删除确认强制触发。
    pub forced: bool,
}

/// 剪贴板同步给用户的一次性提示（同步进程发起，core 弹 toast）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClipNotice {
    /// 复制了图片但局域网里没有同圈设备在线：不发，本次引擎运行期间只提示一次。
    ImageLanOnly,
    /// 复制的图片超过单张上限（`max_mb`，即当时的设置值）：不发。
    ImageTooLarge { max_mb: u32 },
    /// 收到的图片预告超过本机设的单张上限（`max_mb`）：不列出、不拉取。
    IncomingTooLarge { max_mb: u32 },
    /// 同圈里另有一台设备号与本机相同的设备（同型号手机常见）：会互相收不全。每进程只提示一次。
    IdConflict,
}

/// 图片超限提示文案（桌面 toast 与移动端提示共用）。
pub fn image_too_large_text(max_mb: u32) -> String {
    format!("图片超过 {max_mb} MB，未同步")
}

/// 收到的图片超过本机上限的提示文案。
pub fn incoming_too_large_text(max_mb: u32) -> String {
    format!("收到的图片超过本机上限 {max_mb} MB，未接收")
}

/// 互传收妥的提示文案（桌面 toast 与移动端提示共用，不含内容）：存成文件时说名字与所在目录名，
/// 短文本进了剪贴板时只说已放入。
pub fn transfer_done_text(name: &str, path: &str, to_clipboard: bool) -> String {
    if to_clipboard {
        return "已收到文本，已放入剪贴板".into();
    }
    // 路径来自本机，两种分隔符都认，桌面与移动共用
    let mut parts = path.rsplit(['/', '\\']).filter(|p| !p.is_empty());
    let folder = parts.nth(1).unwrap_or("接收目录");
    format!("已收到 {name}，保存在 {folder}")
}

/// 互传没收成的提示文案。
pub fn transfer_failed_text(reason: &str) -> String {
    format!("接收失败：{reason}")
}

/// 开关关着时传输操作的回答。
pub const TRANSFER_DISABLED: &str = "互传文件功能未启用";

/// 是否为互传文件的操作（受 [`ANY_FILE`] 控制）。
pub fn is_transfer_op(op: Op) -> bool {
    matches!(
        op,
        Op::TransferAccept
            | Op::TransferReject
            | Op::TransferCancel
            | Op::TransferList
            | Op::TransferSend
            | Op::TransferClear
    )
}

/// 文件大小的显示：B / KB / MB / GB。
pub fn transfer_size_text(n: u64) -> String {
    const K: f64 = 1024.0;
    match n as f64 {
        b if b < K => format!("{n} B"),
        b if b < K * K => format!("{:.0} KB", b / K),
        b if b < K * K * K => format!("{:.1} MB", b / K / K),
        b => format!("{:.2} GB", b / K / K / K),
    }
}

/// 有文件待确认的提示文案（不含内容）；可执行类加警示。
pub fn transfer_pending_text(from: &str, name: &str, size: u64, risky: bool) -> String {
    let from = match from.trim() {
        "" => "对方设备",
        f => f,
    };
    let mut t = format!("{from} 要发送 {name}（{}）", transfer_size_text(size));
    if risky {
        t.push_str("，可能是可执行文件，请确认来源");
    }
    t
}

/// 传输 id 能否原样放进命令行（`--transfer <id>`）：id 来自对端，只认 ASCII 字母数字与 `-_.`、
/// 不以 `-` 开头、不超过 160 字节。
pub fn transfer_id_is_plain(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 160
        && !id.starts_with('-')
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

/// 撞号提示文案（桌面 toast 与移动端提示共用）。
pub const ID_CONFLICT_TEXT: &str = "局域网里另有一台设备与本机设备号相同，剪贴板会收不全；在其中一台上「加入设备」加入另一台即可自动换号";

/// 同步进程 → core。`Debug` 不打剪贴板正文与缩略图。
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
#[allow(clippy::large_enum_variant)] // 逐帧收发即用即弃；只 Box 用量仍超阈值，不值得
pub enum FromSync {
    Status(Status),
    Request {
        id: u64,
        method: String,
        #[serde(default)]
        params: Value,
    },
    /// 回应 [`ToSync::Command`]。
    CommandReply {
        id: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        result: Option<Value>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    /// 局域网收到的剪贴板文本（已按 id 去重）。`from_name` 为来源设备的显示名，取不到时同设备号。
    ClipReceived {
        from_name: String,
        from_dev: String,
        id: String,
        text: String,
        /// 同步进程已把它写进了系统剪贴板（开了自动写入且写成功）；提示据此说「可直接粘贴」。
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        written: bool,
    },
    /// 局域网收到的图片预告：只有缩略图，原图由用户点选后再拉取。
    ClipImageOffer {
        from_dev: String,
        from_name: String,
        id: String,
        size: u32,
        thumb_png: Vec<u8>,
    },
    ClipNotice {
        kind: ClipNotice,
    },
    /// 互传收妥：存成了文件（`path`），或短文本已写进系统剪贴板（`to_clipboard`，`path` 为空）。
    /// `name` 是清洗后的文件名；不含内容。
    TransferDone {
        id: String,
        from_name: String,
        name: String,
        size: u64,
        kind: TransferKind,
        path: String,
        to_clipboard: bool,
    },
    /// 互传没收成（接收目录不可用、中断、大小不符等）。
    TransferFailed {
        from_name: String,
        reason: String,
    },
    /// 有文件待用户确认（超出自动接收上限，或是可执行 / 脚本 / 快捷方式类文件）；`expires_at_ms` 之后作废。
    /// `risky` 为可执行类扩展名，界面据此加警示；`from_key` 为对端稳定标识（设备号，取不到时为实例 key），
    /// 按对端计数时用它而不用可改的显示名。
    TransferPending {
        id: String,
        from_name: String,
        #[serde(default)]
        from_key: String,
        name: String,
        size: u64,
        kind: TransferKind,
        expires_at_ms: u64,
        #[serde(default)]
        risky: bool,
    },
    /// 传输进度（收或发）。
    TransferProgress {
        id: String,
        done: u64,
        total: u64,
        dir: Direction,
    },
    /// 传输状态变化；`reason` 为失败、拒绝、取消的原因。每次都带文件名（清洗后）、大小、
    /// 对端设备名与方向：自动接收的文件没有待确认事件，界面凭这一条就能列出。
    TransferState {
        id: String,
        state: TransferState,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
        name: String,
        size: u64,
        peer: String,
        dir: Direction,
    },
}

/// 传输方向。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Direction {
    In,
    Out,
}

/// 传输状态；也是传输记录文件里的状态（序列化名固定，旧记录要能读）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TransferState {
    Pending,
    Active,
    Done,
    Rejected,
    Cancelled,
    Failed,
}

/// 互传内容的种类（与 `wind_lan::FileKind` 同形）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TransferKind {
    File,
    Image,
    Text,
}

impl std::fmt::Debug for FromSync {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            FromSync::Status(s) => f.debug_tuple("Status").field(s).finish(),
            FromSync::Request { id, method, params } => f
                .debug_struct("Request")
                .field("id", id)
                .field("method", method)
                .field("params", params)
                .finish(),
            FromSync::CommandReply { id, result, error } => f
                .debug_struct("CommandReply")
                .field("id", id)
                .field("result", result)
                .field("error", error)
                .finish(),
            FromSync::ClipReceived {
                from_name,
                from_dev,
                id,
                text,
                written,
            } => f
                .debug_struct("ClipReceived")
                .field("from_name", from_name)
                .field("from_dev", from_dev)
                .field("id", id)
                .field("text_len", &text.len())
                .field("written", written)
                .finish(),
            FromSync::ClipImageOffer {
                from_dev,
                from_name,
                id,
                size,
                thumb_png,
            } => f
                .debug_struct("ClipImageOffer")
                .field("from_dev", from_dev)
                .field("from_name", from_name)
                .field("id", id)
                .field("size", size)
                .field("thumb_len", &thumb_png.len())
                .finish(),
            FromSync::ClipNotice { kind } => {
                f.debug_struct("ClipNotice").field("kind", kind).finish()
            }
            FromSync::TransferDone {
                id,
                from_name,
                name,
                size,
                kind,
                path,
                to_clipboard,
            } => f
                .debug_struct("TransferDone")
                .field("id", id)
                .field("from_name", from_name)
                .field("name", name)
                .field("size", size)
                .field("kind", kind)
                .field("path", path)
                .field("to_clipboard", to_clipboard)
                .finish(),
            FromSync::TransferFailed { from_name, reason } => f
                .debug_struct("TransferFailed")
                .field("from_name", from_name)
                .field("reason", reason)
                .finish(),
            FromSync::TransferPending {
                id,
                from_name,
                from_key,
                name,
                size,
                kind,
                expires_at_ms,
                risky,
            } => f
                .debug_struct("TransferPending")
                .field("id", id)
                .field("from_name", from_name)
                .field("from_key", from_key)
                .field("name", name)
                .field("size", size)
                .field("kind", kind)
                .field("expires_at_ms", expires_at_ms)
                .field("risky", risky)
                .finish(),
            FromSync::TransferProgress {
                id,
                done,
                total,
                dir,
            } => f
                .debug_struct("TransferProgress")
                .field("id", id)
                .field("done", done)
                .field("total", total)
                .field("dir", dir)
                .finish(),
            FromSync::TransferState {
                id,
                state,
                reason,
                name,
                size,
                peer,
                dir,
            } => f
                .debug_struct("TransferState")
                .field("id", id)
                .field("state", state)
                .field("reason", reason)
                .field("name", name)
                .field("size", size)
                .field("peer", peer)
                .field("dir", dir)
                .finish(),
        }
    }
}

impl FromSync {
    pub fn command_reply(id: u64, r: Result<Value, String>) -> FromSync {
        match r {
            Ok(v) => FromSync::CommandReply {
                id,
                result: Some(v),
                error: None,
            },
            Err(e) => FromSync::CommandReply {
                id,
                result: None,
                error: Some(e),
            },
        }
    }
}

fn invalid(e: impl std::fmt::Display) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, e.to_string())
}

/// 写一帧并 flush。
pub fn write_frame<W: Write, T: Serialize>(w: &mut W, msg: &T) -> io::Result<()> {
    let payload = serde_json::to_vec(msg).map_err(invalid)?;
    if payload.len() > MAX_FRAME {
        return Err(invalid(format!("帧长 {} 超过上限", payload.len())));
    }
    let mut buf = Vec::with_capacity(4 + payload.len());
    buf.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    buf.extend_from_slice(&payload);
    w.write_all(&buf)?;
    w.flush()
}

/// 读一帧。对端正常关闭（帧边界处 EOF）返回 `Ok(None)`。
pub fn read_frame<R: Read, T: for<'de> Deserialize<'de>>(r: &mut R) -> io::Result<Option<T>> {
    let mut len = [0u8; 4];
    match r.read_exact(&mut len) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(e),
    }
    let len = u32::from_be_bytes(len) as usize;
    if len > MAX_FRAME {
        return Err(invalid(format!("帧长 {len} 超过上限")));
    }
    let mut buf = vec![0u8; len];
    r.read_exact(&mut buf)?;
    serde_json::from_slice(&buf).map(Some).map_err(invalid)
}

#[cfg(test)]
#[path = "lib_tests.rs"]
mod tests;
