//! 数据同步的纯逻辑（设计 docs/design/data-sync.md）：无网络、无异步、无文件监听。
//!
//! - [`backend`]：远端存储 trait 与带故障注入的内存后端
//! - [`crypto`]：DEK（同步密钥）、对象加解密、blob id、`meta.json`
//! - [`devices`]：设备名册（`devices/<dev>/info`）
//! - [`manifest`]：每设备清单与远端布局
//! - [`plan`]：逐文件裁决；[`merge`]：三方合并；[`scope`]：同步范围
//! - [`engine`]：一次同步的编排；[`remote`]：初始化/加入/重置/回收
//! - [`identity`]：加入/退出设备组、认领设备、改设备号
//! - [`link`]：同步配置文本的编解码
//! - [`state`]：可序列化的本机状态与退避
//! - [`usage`]：远端空间占用

pub mod backend;
pub mod crypto;
pub mod devices;
pub mod engine;
pub mod error;
pub mod identity;
pub mod ids;
pub mod learn;
pub mod level;
pub mod link;
pub mod local;
pub mod manifest;
pub mod merge;
#[cfg(feature = "net")]
pub mod net;
pub mod plan;
pub mod remote;
pub mod scope;
pub mod state;
pub mod usage;

pub use backend::{
    AccountState, AccountStatus, Backend, BackendError, LevelOutcome, MemBackend, ObjMeta,
    PlannedOp, ProviderUsage, QuotaReason, RELOGIN,
};
pub use crypto::Dek;
pub use engine::{SyncCtx, SyncReport, sync_once};
pub use error::SyncError;
pub use local::{LocalError, LocalStore, MemLocal};
#[cfg(feature = "net")]
pub use net::{S3Backend, S3Config, WebDavBackend, WebDavConfig};
pub use scope::{Class, DeviceClass, Kind, Namespace, Resource, classify, in_scope, kind};
pub use state::SyncState;
