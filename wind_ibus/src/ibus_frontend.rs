//! 前端入口：连 IBus 总线、注册工厂、常驻。
//!
//! 不用 librush 的 `IBus::new`（它内部的 `Engine::new` 把路径写死为 `/Engine/1`），
//! 自己连接总线并注册工厂，让每实例拿到递增的 `/Engine/N` 路径。
//!
//! 推送路由：核心的推送帧（上屏 / 模式变化）发给**当前活跃**的引擎实例
//! （最近 `focus_in` 的那个），与核心的 `push_to_active` 语义一致。

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex, OnceLock, Weak};

use anyhow::Result;
use librush::ibus::{IBusEngineBackend, LookupTable};
use tracing::{info, warn};
use zbus::connection::Builder;
use zbus::names::WellKnownName;
use zbus::object_server::SignalEmitter;

use crate::context::EngineContext;
use crate::engine::WindIbusEngine;
use crate::factory::WindFactory;
use crate::property::update_property;
use crate::response::{Response, parse_frame};
use wind_ipc::protocol::{COMMIT_FLAG_CHINESE_MODE, COMMIT_FLAG_MODE_CHANGED};

/// component XML 里的引擎名（`<engines><engine><name>`）。
pub const ENGINE_NAME: &str = "windinput";

/// component XML 里的组件名，也是本进程向 IBus 申请的 well-known name。
pub const COMPONENT_NAME: &str = "com.github.windinput.IBus";

/// 当前活跃引擎的对象路径（`focus_in` 时更新）。
static ACTIVE_PATH: Mutex<String> = Mutex::new(String::new());

/// 各实例的显示上下文；推送线程与 D-Bus 方法必须共用同一份去重状态。
static CONTEXTS: LazyLock<Mutex<HashMap<String, Weak<Mutex<EngineContext>>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// 引擎构造时登记上下文；Weak 避免注册表把已销毁的引擎状态永久留住。
pub fn register_context(path: &str, ctx: &Arc<Mutex<EngineContext>>) {
    CONTEXTS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(path.to_string(), Arc::downgrade(ctx));
}

fn context_for(path: &str) -> Option<Arc<Mutex<EngineContext>>> {
    CONTEXTS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(path)
        .and_then(Weak::upgrade)
}

/// 引擎 `focus_in` 时调用，标记本实例为推送目标。
pub fn set_active_path(path: String) {
    *ACTIVE_PATH.lock().unwrap_or_else(|e| e.into_inner()) = path;
}

struct PushJob {
    path: String,
    response: Response,
    ctx: Arc<Mutex<EngineContext>>,
}

struct PushSink {
    sender: tokio::sync::mpsc::UnboundedSender<PushJob>,
}

static SINK: OnceLock<PushSink> = OnceLock::new();

/// 登记推送桥接所需的连接与运行时；重复调用返回 false（首个生效）。
pub fn install_push_sink(conn: zbus::Connection, rt: tokio::runtime::Handle) -> bool {
    let (sender, mut receiver) = tokio::sync::mpsc::unbounded_channel::<PushJob>();
    // 单 worker 顺序应用推送：并行 spawn 会让清组合越过前一条组合更新。
    rt.spawn(async move {
        while let Some(job) = receiver.recv().await {
            let Ok(se) = SignalEmitter::new(&conn, job.path.as_str()) else {
                warn!("推送帧无法构造 SignalEmitter（path={}）", job.path);
                continue;
            };
            if let Err(e) = apply_push_response(&se, job.response, job.ctx).await {
                warn!("推送帧应用失败: {e}");
            }
        }
    });
    SINK.set(PushSink { sender }).is_ok()
}

/// 推送线程调用：把一帧转成 D-Bus 动作后立刻返回（不阻塞后续帧的读取）。
pub fn dispatch_push_frame(frame: &[u8]) {
    let Some(sink) = SINK.get() else {
        return;
    };
    let response = parse_frame(frame);
    if matches!(
        response,
        Response::Ignored | Response::Unknown { .. } | Response::Error { .. }
    ) {
        return;
    }
    let path = ACTIVE_PATH
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    if path.is_empty() {
        // 还没有任何引擎 focus_in：推送无处投递，丢弃。
        return;
    }
    let Some(ctx) = context_for(&path) else {
        warn!("推送目标没有已登记的引擎上下文（path={path}）");
        return;
    };
    if sink
        .sender
        .send(PushJob {
            path,
            response,
            ctx,
        })
        .is_err()
    {
        warn!("推送处理任务已停止，丢弃当前帧");
    }
}

async fn apply_push_response(
    se: &SignalEmitter<'_>,
    response: Response,
    ctx: Arc<Mutex<EngineContext>>,
) -> zbus::Result<()> {
    match response {
        Response::CommitText { text, flags, .. } => {
            if flags & u32::from(COMMIT_FLAG_MODE_CHANGED) != 0 {
                let chinese = flags & u32::from(COMMIT_FLAG_CHINESE_MODE) != 0;
                update_property(se, chinese).await?;
            }
            <WindIbusEngine as IBusEngineBackend>::commit_text(se, text).await?;
            apply_preedit_change(se, clear_shared_preedit(&ctx)).await?;
            hide_lookup(se, &ctx).await
        }
        Response::CommitTextWithCursor { text, .. } | Response::KeyType { text } => {
            <WindIbusEngine as IBusEngineBackend>::commit_text(se, text).await?;
            apply_preedit_change(se, clear_shared_preedit(&ctx)).await?;
            hide_lookup(se, &ctx).await
        }
        // 服务端在失焦 / 状态变化时推完整状态：顶栏图标跟着中英模式走。
        Response::ModePush { chinese_mode, .. } | Response::ModeStatus { chinese_mode } => {
            update_property(se, chinese_mode).await
        }
        Response::UpdateComposition { text, .. } => {
            apply_preedit_change(se, set_shared_preedit(&ctx, text)).await
        }
        Response::ClearComposition | Response::ClearThenPassThrough => {
            apply_preedit_change(se, clear_shared_preedit(&ctx)).await?;
            hide_lookup(se, &ctx).await
        }
        // 候选页只走同步查询，不在推送通道处理；其余响应没有推送动作。
        _ => Ok(()),
    }
}

#[derive(Debug, PartialEq)]
enum PreeditChange {
    Show(String),
    Hide,
    None,
}

fn set_shared_preedit(ctx: &Arc<Mutex<EngineContext>>, text: String) -> PreeditChange {
    let changed = ctx
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .set_composition(text.clone());
    if !changed {
        PreeditChange::None
    } else if text.is_empty() {
        PreeditChange::Hide
    } else {
        PreeditChange::Show(text)
    }
}

fn clear_shared_preedit(ctx: &Arc<Mutex<EngineContext>>) -> PreeditChange {
    if ctx
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear_composition()
    {
        PreeditChange::Hide
    } else {
        PreeditChange::None
    }
}

async fn apply_preedit_change(se: &SignalEmitter<'_>, change: PreeditChange) -> zbus::Result<()> {
    match change {
        PreeditChange::Show(text) => show_preedit(se, &text).await,
        PreeditChange::Hide => hide_preedit(se).await,
        PreeditChange::None => Ok(()),
    }
}

async fn show_preedit(se: &SignalEmitter<'_>, text: &str) -> zbus::Result<()> {
    use librush::ibus::IBusPreeditFocusMode;
    let cursor = text.chars().count() as u32;
    <WindIbusEngine as IBusEngineBackend>::update_preedit_text(
        se,
        text.to_string(),
        cursor,
        true,
        IBusPreeditFocusMode::Clear,
    )
    .await
}

async fn hide_preedit(se: &SignalEmitter<'_>) -> zbus::Result<()> {
    use librush::ibus::IBusPreeditFocusMode;
    <WindIbusEngine as IBusEngineBackend>::update_preedit_text(
        se,
        String::new(),
        0,
        false,
        IBusPreeditFocusMode::Clear,
    )
    .await
}

async fn hide_lookup(se: &SignalEmitter<'_>, ctx: &Arc<Mutex<EngineContext>>) -> zbus::Result<()> {
    if !ctx
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .set_candidates_visible(false)
    {
        return Ok(());
    }
    let Ok(table) = LookupTable::new(Vec::new(), 1, false, false) else {
        return Ok(());
    };
    <WindIbusEngine as IBusEngineBackend>::update_lookup_table(se, &table, false).await
}

/// 连上 IBus 并常驻，直到 IBus 断开连接。
pub async fn run() -> Result<()> {
    // 设置程序 / 鼠标选词都靠推送线程；引擎创建前也先起好。
    crate::push_listener::ensure_started();

    let addr = librush::ibus::get_ibus_addr().map_err(|e| {
        anyhow::anyhow!("获取 IBus 总线地址失败（IBUS_ADDRESS / $DISPLAY 未就绪）: {e}")
    })?;

    // 连接 IBus 总线（librush 的 `init` 模块是私有的，自己建连接）。
    let conn = Builder::address(addr.as_str())?
        .build()
        .await
        .map_err(|e| anyhow::anyhow!("连接 IBus 失败: {e}"))?;

    // 注册工厂（自己实现，递增路径）。
    WindFactory::new(conn.clone())
        .register()
        .await
        .map_err(|e| anyhow::anyhow!("注册工厂失败: {e}"))?;

    // 请求组件名称。
    let name =
        WellKnownName::try_from(COMPONENT_NAME).map_err(|e| anyhow::anyhow!("组件名无效: {e}"))?;
    conn.request_name(name)
        .await
        .map_err(|e| anyhow::anyhow!("请求名称失败: {e}"))?;

    install_push_sink(conn, tokio::runtime::Handle::current());
    info!("windinput-ibus 已注册到 IBus（component {COMPONENT_NAME}）");

    // 引擎进程由 IBus 启停：连接断开（ibus-daemon 退出）时由运行时收尾。
    std::future::pending::<()>().await;
    Ok(())
}

#[cfg(test)]
#[path = "ibus_frontend_tests.rs"]
mod tests;
