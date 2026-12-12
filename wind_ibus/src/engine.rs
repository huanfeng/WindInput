//! IBus 引擎实现：keysym → 核心服务 → 上屏 / 预编辑 / 候选表。
//!
//! 三条铁律：
//! 1. **异步命令一律 `send_async`**（带 `ASYNC_FLAG`）：服务端不回 ACK，前端等就是白等
//!    2s 超时，宿主侧表现为切换/退格卡顿。
//! 2. 按键走请求/响应；回包是 `KeyAction` 族（见 `response.rs`），不是候选页。
//! 3. 候选页要单独拉 `CMD_UIELEMENT_QUERY`——服务端的候选窗在 Linux 上是给 addon 位图用的，
//!    IBus 用原生候选表，只能走快照拉取。

use std::os::unix::net::UnixStream;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use anyhow::Result;
use librush::ibus::xkeysym::{KeyCode, Keysym};
use librush::ibus::{
    IBusEngine, IBusEngineBackend, IBusModifierState, IBusPreeditFocusMode, LookupTable,
};
use tracing::{debug, info, warn};
use wind_ipc::protocol::*;
use zbus::fdo;
use zbus::object_server::{ObjectServer, SignalEmitter};

use crate::candidates::{MAX_PAGE_SIZE, build_lookup_table};
use crate::context::EngineContext;
use crate::engine_iface::EngineIface;
use crate::keymap::{keysym_to_vk, modifier_side};
use crate::property::{register_properties, update_property};
use crate::protocol::{
    FOCUS_LOST_REASON_THREAD, base_modifiers, client_token, encode_candidate_scroll,
    encode_candidate_select, encode_caret_update, encode_client_token, encode_focus_gained,
    encode_focus_lost, encode_key_event_payload,
};
use crate::response::{Response, parse_frame};
use crate::service_client::{READ_TIMEOUT, connect_bridge, send_and_read, send_async};

const CANDIDATE_QUERY_TIMEOUT: Duration = Duration::from_millis(300);
const MAX_CURSOR_MOVES: u32 = 64;
const MAX_DELETE_CHARS: u32 = 1024;

/// 声明 IBus 面板的每页上限：核心按 `min(配置, 16)` 分页。
///
/// 核心配置大于 16 时，若前端只在自己这边截断，被截掉的尾部候选永远翻不到；
/// 声明后核心按同一页长切页，所有候选都能通过翻页到达。旧核心不认识这个
/// action 会直接忽略，退回前端截断。
fn declare_page_limit(stream: &mut UnixStream) -> Result<()> {
    let payload = UiElementActionPayload {
        action: UIELEMENT_ACTION_SET_PAGE_SIZE,
        arg: MAX_PAGE_SIZE,
    }
    .to_bytes();
    // 异步发送：服务端不回 ACK；声明失败只影响页长，不值得让按键路径重试。
    send_async(stream, CMD_UIELEMENT_ACTION, &payload)
}

/// 建连后立即声明页长；声明与连接同生，断线重连会再发一次。
fn connect_declared() -> Result<UnixStream> {
    let mut stream = connect_bridge()?;
    let _ = declare_page_limit(&mut stream);
    Ok(stream)
}

struct SurroundingText {
    text: String,
    cursor: u32,
    anchor: u32,
}

/// 我们实现的 IBus 引擎。每个实例对应一个 IBus 输入上下文。
pub struct WindIbusEngine {
    bridge: Mutex<Option<UnixStream>>,
    ctx: Arc<Mutex<EngineContext>>,
    /// 最近一次下发的候选表：隐藏时复用同一份（`update_lookup_table(visible=false)`）。
    last_lookup: Option<LookupTable>,
    /// 本实例的客户端 token（高 32 位标记 + 低 32 位实例 id）。
    client_token: u64,
    /// 本实例在 D-Bus 上的对象路径（`/org/freedesktop/IBus/Engine/N`）。
    object_path: String,
    app: String,
    surrounding: Option<SurroundingText>,
    content_type: (u32, u32),
    focused: bool,
}

impl WindIbusEngine {
    pub fn new(id: u32) -> Self {
        // 全局只起一个推送监听线程（Once 内部），设置程序与鼠标选词都靠它。
        crate::push_listener::ensure_started();
        let object_path = format!("/org/freedesktop/IBus/Engine/{id}");
        let ctx = Arc::new(Mutex::new(EngineContext::default()));
        crate::ibus_frontend::register_context(&object_path, &ctx);
        info!("IBus engine #{id} 初始化完成（{object_path}）");
        Self {
            bridge: Mutex::new(None),
            ctx,
            last_lookup: None,
            client_token: client_token(id),
            object_path,
            app: String::new(),
            surrounding: None,
            content_type: (0, 0),
            focused: false,
        }
    }

    fn lock_context(&self) -> MutexGuard<'_, EngineContext> {
        self.ctx.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn content_type(&self) -> (u32, u32) {
        self.content_type
    }

    pub fn set_content_type(&mut self, purpose: u32, hints: u32) {
        self.content_type = (purpose, hints);
        if self.focused {
            self.report_focus();
        }
    }

    pub fn set_surrounding_text(&mut self, text: String, cursor: u32, anchor: u32) {
        self.surrounding = Some(SurroundingText {
            text,
            cursor,
            anchor,
        });
    }

    pub fn focus_in_with_app(&mut self, app: Option<String>) {
        self.begin_focus(app);
    }

    fn begin_focus(&mut self, app: Option<String>) {
        self.focused = true;
        self.app = app.unwrap_or_default();
        self.surrounding = None;
        crate::ibus_frontend::set_active_path(self.object_path.clone());
        self.report_focus();
    }

    fn report_focus(&self) {
        let payload = encode_focus_gained(
            self.client_token,
            &self.app,
            "",
            password_scope_mask(self.content_type.0),
        );
        let _ = tokio::task::block_in_place(|| self.notify(CMD_FOCUS_GAINED, &payload));
    }

    fn current_prev_char(&self) -> u16 {
        self.surrounding.as_ref().map_or(0, |s| {
            prev_char_from_surrounding(&s.text, s.cursor, s.anchor)
        })
    }

    /// 同步请求：写帧 + 读回包。失败即丢弃连接，下次按键重连。
    fn request(&self, command: u16, payload: &[u8]) -> Result<Vec<u8>> {
        self.request_with_timeout(command, payload, READ_TIMEOUT)
    }

    /// 候选快照使用独立的短读超时，避免核心异常时在按键后再卡满 2 秒。
    fn request_with_timeout(
        &self,
        command: u16,
        payload: &[u8],
        read_timeout: Duration,
    ) -> Result<Vec<u8>> {
        let mut guard = self.bridge.lock().unwrap_or_else(|e| e.into_inner());
        if guard.is_none() {
            *guard = Some(connect_declared()?);
        }
        let stream = guard.as_mut().expect("bridge just established");
        let result = stream
            .set_read_timeout(Some(read_timeout))
            .map_err(anyhow::Error::from)
            .and_then(|()| send_and_read(stream, command, payload));
        match result {
            Ok(frame) => Ok(frame),
            Err(e) => {
                *guard = None;
                Err(e)
            }
        }
    }

    /// 异步只写：不读回包（服务端也不会发）。
    fn notify(&self, command: u16, payload: &[u8]) -> Result<()> {
        let mut guard = self.bridge.lock().unwrap_or_else(|e| e.into_inner());
        if guard.is_none() {
            *guard = Some(connect_declared()?);
        }
        let stream = guard.as_mut().expect("bridge just established");
        match send_async(stream, command, payload) {
            Ok(()) => Ok(()),
            Err(e) => {
                *guard = None;
                Err(e)
            }
        }
    }

    /// 拉一次候选快照并更新 IBus 候选表。
    ///
    /// 优先走带注释版本；老核心不认识新命令（回 `Unknown`），此时回退到纯文本版本。
    fn query_page(&self) -> Option<(UiElementPage, Vec<String>)> {
        if let Ok(frame) =
            self.request_with_timeout(CMD_UIELEMENT_QUERY_COMMENTS, &[], CANDIDATE_QUERY_TIMEOUT)
            && let Response::CandidatePage { page, comments } = parse_frame(&frame)
        {
            return Some((page, comments));
        }
        let frame = self
            .request_with_timeout(CMD_UIELEMENT_QUERY, &[], CANDIDATE_QUERY_TIMEOUT)
            .ok()?;
        match parse_frame(&frame) {
            Response::CandidatePage { page, comments } => Some((page, comments)),
            other => {
                debug!("UIELEMENT_QUERY 回包不是候选页: {other:?}");
                None
            }
        }
    }

    async fn commit(&mut self, se: &SignalEmitter<'_>, text: &str) -> fdo::Result<()> {
        if text.is_empty() {
            return Ok(());
        }
        <Self as IBusEngineBackend>::commit_text(se, text.to_string())
            .await
            .map_err(|e| fdo::Error::Failed(e.to_string()))?;
        // 宿主通常随后推送新 surrounding text；收到前宁可未知，也不能沿用提交前的光标。
        self.surrounding = None;
        Ok(())
    }

    async fn delete_surrounding(
        &mut self,
        se: &SignalEmitter<'_>,
        offset: i32,
        nchars: u32,
    ) -> fdo::Result<()> {
        EngineIface::delete_surrounding_text(se, offset, nchars)
            .await
            .map_err(|e| fdo::Error::Failed(e.to_string()))?;
        self.surrounding = None;
        Ok(())
    }

    /// 通过 IBus 转发方向键移动宿主光标；keycode=0 由前端按当前布局反查。
    async fn move_cursor(
        &mut self,
        se: &SignalEmitter<'_>,
        keyval: Keysym,
        count: u32,
    ) -> fdo::Result<()> {
        let mut release = IBusModifierState::new_with_raw_value(0);
        release.set_release(true);
        let release_state = release.raw_value();
        for _ in 0..bounded_cursor_moves(count) {
            // 按下与松开成对发送，避免宿主看到一直处于按下状态的方向键。
            for state in [0, release_state] {
                EngineIface::forward_key_event(se, keyval.into(), 0, state)
                    .await
                    .map_err(|e| fdo::Error::Failed(e.to_string()))?;
            }
        }
        self.surrounding = None;
        Ok(())
    }

    /// 中英模式变化时更新顶栏图标：GNOME 读 `InputMode` 属性的 symbol（中 / A）。
    async fn update_mode_indicator(
        &self,
        se: &SignalEmitter<'_>,
        chinese: bool,
    ) -> fdo::Result<()> {
        update_property(se, chinese)
            .await
            .map_err(|e| fdo::Error::Failed(e.to_string()))
    }

    async fn show_preedit(&mut self, se: &SignalEmitter<'_>, text: &str) -> fdo::Result<()> {
        let cursor = text.chars().count() as u32;
        <Self as IBusEngineBackend>::update_preedit_text(
            se,
            text.to_string(),
            cursor,
            true,
            IBusPreeditFocusMode::Clear,
        )
        .await
        .map_err(|e| fdo::Error::Failed(e.to_string()))
    }

    async fn hide_preedit(&mut self, se: &SignalEmitter<'_>) -> fdo::Result<()> {
        <Self as IBusEngineBackend>::update_preedit_text(
            se,
            String::new(),
            0,
            false,
            IBusPreeditFocusMode::Clear,
        )
        .await
        .map_err(|e| fdo::Error::Failed(e.to_string()))
    }

    /// 组合串变了就同步预编辑；没变不重发（宿主会重排文本）。
    async fn sync_preedit(&mut self, se: &SignalEmitter<'_>, text: String) -> fdo::Result<()> {
        if !self.lock_context().set_composition(text.clone()) {
            return Ok(());
        }
        if text.is_empty() {
            self.hide_preedit(se).await
        } else {
            self.show_preedit(se, &text).await
        }
    }

    async fn hide_lookup(&mut self, se: &SignalEmitter<'_>) -> fdo::Result<()> {
        if !self.lock_context().set_candidates_visible(false) {
            return Ok(());
        }
        let table = match &self.last_lookup {
            Some(t) => t.clone(),
            None => LookupTable::new(Vec::new(), 1, false, false)
                .map_err(|_| fdo::Error::Failed("LookupTable::new 失败".into()))?,
        };
        <Self as IBusEngineBackend>::update_lookup_table(se, &table, false)
            .await
            .map_err(|e| fdo::Error::Failed(e.to_string()))
    }

    async fn apply_page(
        &mut self,
        se: &SignalEmitter<'_>,
        page: &UiElementPage,
        comments: &[String],
    ) -> fdo::Result<()> {
        match build_lookup_table(page, comments) {
            Some(table) => {
                self.last_lookup = Some(table);
                let table = self.last_lookup.as_ref().expect("just set");
                <Self as IBusEngineBackend>::update_lookup_table(se, table, true)
                    .await
                    .map_err(|e| fdo::Error::Failed(e.to_string()))?;
                self.lock_context().set_candidates_visible(true);
                Ok(())
            }
            None => self.hide_lookup(se).await,
        }
    }

    /// 发一条按键，返回服务端响应。
    fn send_key(
        &self,
        vk: u32,
        modifiers: u32,
        toggles: u8,
        pressed: bool,
        prev_char: u16,
    ) -> Option<Response> {
        let payload = encode_key_event_payload(vk, modifiers, toggles, pressed, prev_char);
        match self.request(CMD_KEY_EVENT, &payload) {
            Ok(frame) => Some(parse_frame(&frame)),
            Err(e) => {
                warn!("KEY_EVENT 通信失败: {e:#}");
                None
            }
        }
    }

    async fn apply_response(
        &mut self,
        se: &SignalEmitter<'_>,
        response: Response,
    ) -> fdo::Result<bool> {
        match response {
            Response::PassThrough => {
                if self.lock_context().clear_composition() {
                    self.hide_preedit(se).await?;
                }
                Ok(false)
            }
            Response::ClearThenPassThrough => {
                if self.lock_context().clear_composition() {
                    self.hide_preedit(se).await?;
                }
                self.hide_lookup(se).await?;
                Ok(false)
            }
            Response::CommitText {
                text,
                new_composition,
                flags,
            } => {
                // Shift 切换中英会带上 MODE_CHANGED；顶栏图标要跟着变（GNOME 读 symbol）。
                if flags & u32::from(COMMIT_FLAG_MODE_CHANGED) != 0 {
                    let chinese = flags & u32::from(COMMIT_FLAG_CHINESE_MODE) != 0;
                    self.update_mode_indicator(se, chinese).await?;
                }
                // 先上屏再清旧组合：IBus 的 CommitText 不会顺带清掉 marked text。
                self.commit(se, &text).await?;
                if self.lock_context().clear_composition() {
                    self.hide_preedit(se).await?;
                }
                match new_composition {
                    Some(comp) if !comp.is_empty() => {
                        self.lock_context().set_composition(comp.clone());
                        self.show_preedit(se, &comp).await?;
                    }
                    _ => self.hide_lookup(se).await?,
                }
                Ok(true)
            }
            Response::CommitTextWithCursor {
                text,
                cursor_offset,
            } => {
                self.commit(se, &text).await?;
                if self.lock_context().clear_composition() {
                    self.hide_preedit(se).await?;
                }
                self.hide_lookup(se).await?;
                if cursor_offset > 0 {
                    self.move_cursor(se, Keysym::Left, cursor_offset).await?;
                }
                Ok(true)
            }
            Response::UpdateComposition { text, .. } => {
                self.sync_preedit(se, text).await?;
                Ok(true)
            }
            Response::ClearComposition => {
                if self.lock_context().clear_composition() {
                    self.hide_preedit(se).await?;
                }
                self.hide_lookup(se).await?;
                Ok(true)
            }
            Response::HoldComposition { text, .. } => {
                // 超时提交由服务端在下一个按键时收尾；IBus 侧只显示组合，不另起计时器。
                self.sync_preedit(se, text).await?;
                Ok(true)
            }
            Response::CommitAndHold {
                commit_text,
                hold_text,
                ..
            } => {
                self.commit(se, &commit_text).await?;
                if self.lock_context().clear_composition() {
                    self.hide_preedit(se).await?;
                }
                self.sync_preedit(se, hold_text).await?;
                Ok(true)
            }
            Response::CommitThenDefer {
                commit_text,
                deferred,
                ..
            } => {
                self.commit(se, &commit_text).await?;
                // IBus 拿不到触发键 keyup，延迟组合直接立即开。
                self.sync_preedit(se, deferred).await?;
                Ok(true)
            }
            Response::KeyType { text } => {
                self.commit(se, &text).await?;
                self.hide_lookup(se).await?;
                Ok(true)
            }
            Response::ReplaceBackward { count, text } => {
                let count = bounded_delete_chars(count);
                if count > 0 {
                    // 同一连接上的信号保序：先删光标前文本，再插入替换文本。
                    self.delete_surrounding(se, -(count as i32), count).await?;
                }
                self.commit(se, &text).await?;
                Ok(true)
            }
            Response::MoveCursor { count } => {
                self.move_cursor(se, Keysym::Right, count).await?;
                Ok(true)
            }
            Response::DeletePair => {
                self.delete_surrounding(se, -1, 2).await?;
                Ok(true)
            }
            Response::CandidatePage { page, comments } => {
                self.apply_page(se, &page, &comments).await?;
                Ok(true)
            }
            Response::ModePush { chinese_mode, .. } | Response::ModeStatus { chinese_mode } => {
                self.update_mode_indicator(se, chinese_mode).await?;
                Ok(true)
            }
            Response::Consumed | Response::Ignored | Response::Unknown { .. } => Ok(true),
            Response::Error { message } => {
                warn!("回包解析失败: {message}");
                Ok(false)
            }
        }
    }
}

// 不设 Default：每实例必须由工厂分配 id。

/// keyup 的 PassThrough 只是「松键」：不能按按下的语义清组合，否则打字时整串输入闪烁。
fn keyup_pass_through_is_noop(pressed: bool, response: &Response) -> bool {
    !pressed && matches!(response, Response::PassThrough)
}

fn bounded_cursor_moves(count: u32) -> u32 {
    count.clamp(1, MAX_CURSOR_MOVES)
}

fn bounded_delete_chars(count: u32) -> u32 {
    count.min(MAX_DELETE_CHARS)
}

fn password_scope_mask(purpose: u32) -> u64 {
    // IBusInputPurpose：PASSWORD=8，PIN=9；其他值（含未知值）不当作密码框。
    if matches!(purpose, 8 | 9) {
        INPUT_SCOPE_PASSWORD_BIT
    } else {
        0
    }
}

fn prev_char_from_surrounding(text: &str, cursor: u32, anchor: u32) -> u16 {
    // 有选区时光标前字符不稳定；越界与 UTF-16 放不下的字符都按未知处理。
    if cursor == 0 || cursor != anchor || cursor as usize > text.chars().count() {
        return 0;
    }
    text.chars()
        .nth(cursor as usize - 1)
        .and_then(|c| u16::try_from(c as u32).ok())
        .unwrap_or(0)
}

/// IBus 修饰状态 → 协议通用修饰位；再按具体 keysym 补左右专用位。
fn modifiers_for(keyval: Keysym, state: IBusModifierState) -> u32 {
    base_modifiers(
        state.shift(),
        state.control(),
        state.mod1(),
        // Super 在 X11 上通常映射成 Mod4，但 IBus 另发 SUPER_MASK，两处都要认。
        state.mod4() || state.super_(),
    ) | modifier_side(keyval).unwrap_or(0)
}

/// 锁定态：CapsLock 是服务端唯一消费的 toggle。
fn toggles_for(state: IBusModifierState) -> u8 {
    if state.lock() { TOGGLE_CAPSLOCK } else { 0 }
}

impl IBusEngine for WindIbusEngine {
    async fn process_key_event(
        &mut self,
        se: SignalEmitter<'_>,
        _server: &ObjectServer,
        keyval: Keysym,
        _keycode: KeyCode,
        state: IBusModifierState,
    ) -> fdo::Result<bool> {
        let vk = keysym_to_vk(keyval);
        if vk == 0 {
            // 未覆盖的键（中文/多媒体/组合键）交还宿主。
            return Ok(false);
        }
        let modifiers = modifiers_for(keyval, state);
        let toggles = toggles_for(state);
        let pressed = state.is_keydown();
        let prev_char = self.current_prev_char();
        debug!(
            "keysym={keyval:?} → vk=0x{vk:04X} mods=0x{modifiers:02X} toggles=0x{toggles:02X} pressed={pressed}"
        );

        let Some(response) = tokio::task::block_in_place(|| {
            self.send_key(vk, modifiers, toggles, pressed, prev_char)
        }) else {
            return Ok(false);
        };

        let refresh = matches!(
            response,
            Response::Consumed
                | Response::UpdateComposition { .. }
                | Response::ClearComposition
                | Response::CommitText {
                    new_composition: Some(_),
                    ..
                }
                | Response::CommitThenDefer { .. }
                | Response::CommitAndHold { .. }
        );
        // 纯修饰键（Shift/Ctrl）的 keyup 不消费：宿主需要看到松键（如 Shift 选择文本）。
        // 仍执行 apply_response 更新内部状态（中英切换等），但返回值不消费。
        let is_modifier = modifier_side(keyval).is_some();
        // 内核把「非切换键的 keyup」一律回 PassThrough；若照按下的语义清预编辑，
        // 每次松键都会把正在输入的组合清掉，下一键再重建——打字时整串输入持续闪烁。
        let consumed = if is_modifier && !pressed {
            self.apply_response(&se, response).await?;
            false
        } else if keyup_pass_through_is_noop(pressed, &response) {
            false
        } else {
            self.apply_response(&se, response).await?
        };

        if consumed
            && refresh
            && let Some((page, comments)) = tokio::task::block_in_place(|| self.query_page())
        {
            self.apply_page(&se, &page, &comments).await?;
        }
        Ok(consumed)
    }

    async fn set_cursor_location(
        &mut self,
        _se: SignalEmitter<'_>,
        _server: &ObjectServer,
        x: i32,
        y: i32,
        _w: i32,
        h: i32,
    ) -> fdo::Result<()> {
        // 候选跟随光标：服务端用它决定候选窗锚点（IBus 给的是屏幕坐标）。
        let _ = tokio::task::block_in_place(|| {
            self.notify(CMD_CARET_UPDATE, &encode_caret_update(x, y, h))
        });
        Ok(())
    }

    async fn focus_in(
        &mut self,
        _se: SignalEmitter<'_>,
        _server: &ObjectServer,
    ) -> fdo::Result<()> {
        // 不支持 FocusInId 的旧 daemon 走这里；客户端类型不等于应用名，保持未知。
        self.begin_focus(None);
        Ok(())
    }

    async fn focus_out(
        &mut self,
        se: SignalEmitter<'_>,
        _server: &ObjectServer,
    ) -> fdo::Result<()> {
        self.focused = false;
        self.surrounding = None;
        let _ = tokio::task::block_in_place(|| {
            self.notify(
                CMD_FOCUS_LOST,
                &encode_focus_lost(self.client_token, FOCUS_LOST_REASON_THREAD),
            )
        });
        // 失焦时宿主可能不补 keyup：本地状态自己收干净。
        if self.lock_context().clear_composition() {
            self.hide_preedit(&se).await?;
        }
        self.hide_lookup(&se).await?;
        Ok(())
    }

    async fn reset(&mut self, se: SignalEmitter<'_>, _server: &ObjectServer) -> fdo::Result<()> {
        let _ = tokio::task::block_in_place(|| self.notify(CMD_COMPOSITION_TERMINATED, &[]));
        if self.lock_context().clear_composition() {
            self.hide_preedit(&se).await?;
        }
        self.hide_lookup(&se).await?;
        Ok(())
    }

    async fn enable(&mut self, se: SignalEmitter<'_>, _server: &ObjectServer) -> fdo::Result<()> {
        self.lock_context().activate();
        // 先登记 InputMode 属性，GNOME 顶栏才有一个「中 / A」的位置可更新。
        register_properties(&se, true)
            .await
            .map_err(|e| fdo::Error::Failed(e.to_string()))?;
        let _ = tokio::task::block_in_place(|| {
            self.notify(CMD_IME_ACTIVATED, &encode_client_token(self.client_token))
        });
        Ok(())
    }

    async fn disable(&mut self, se: SignalEmitter<'_>, _server: &ObjectServer) -> fdo::Result<()> {
        let _ = tokio::task::block_in_place(|| {
            self.notify(CMD_IME_DEACTIVATED, &encode_client_token(self.client_token))
        });
        if self.lock_context().has_composition() {
            self.hide_preedit(&se).await?;
        }
        self.hide_lookup(&se).await?;
        self.lock_context().deactivate();
        Ok(())
    }

    async fn candidate_clicked(
        &mut self,
        se: SignalEmitter<'_>,
        _server: &ObjectServer,
        index: u32,
        _button: u32,
        _state: u32,
    ) -> fdo::Result<()> {
        let idx = index as i32;
        let _ = tokio::task::block_in_place(|| {
            self.request(CMD_CANDIDATE_SELECT, &encode_candidate_select(idx))
        });
        // 上屏文本经推送通道回来（同步请求只回 ACK），这里先刷新候选表。
        if let Some((page, comments)) = tokio::task::block_in_place(|| self.query_page()) {
            self.apply_page(&se, &page, &comments).await?;
        } else {
            self.hide_lookup(&se).await?;
        }
        Ok(())
    }

    async fn page_up(&mut self, se: SignalEmitter<'_>, _server: &ObjectServer) -> fdo::Result<()> {
        let _ = tokio::task::block_in_place(|| {
            self.request(CMD_CANDIDATE_SELECT, &encode_candidate_select(-1))
        });
        if let Some((page, comments)) = tokio::task::block_in_place(|| self.query_page()) {
            self.apply_page(&se, &page, &comments).await?;
        }
        Ok(())
    }

    async fn page_down(
        &mut self,
        se: SignalEmitter<'_>,
        _server: &ObjectServer,
    ) -> fdo::Result<()> {
        let _ = tokio::task::block_in_place(|| {
            self.request(CMD_CANDIDATE_SELECT, &encode_candidate_select(-2))
        });
        if let Some((page, comments)) = tokio::task::block_in_place(|| self.query_page()) {
            self.apply_page(&se, &page, &comments).await?;
        }
        Ok(())
    }

    async fn cursor_up(
        &mut self,
        se: SignalEmitter<'_>,
        _server: &ObjectServer,
    ) -> fdo::Result<()> {
        let _ = tokio::task::block_in_place(|| {
            self.request(CMD_CANDIDATE_SCROLL, &encode_candidate_scroll(1))
        });
        if let Some((page, comments)) = tokio::task::block_in_place(|| self.query_page()) {
            self.apply_page(&se, &page, &comments).await?;
        }
        Ok(())
    }

    async fn cursor_down(
        &mut self,
        se: SignalEmitter<'_>,
        _server: &ObjectServer,
    ) -> fdo::Result<()> {
        let _ = tokio::task::block_in_place(|| {
            self.request(CMD_CANDIDATE_SCROLL, &encode_candidate_scroll(-1))
        });
        if let Some((page, comments)) = tokio::task::block_in_place(|| self.query_page()) {
            self.apply_page(&se, &page, &comments).await?;
        }
        Ok(())
    }
}

#[cfg(test)]
#[path = "engine_tests.rs"]
mod tests;
