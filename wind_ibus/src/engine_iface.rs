//! 自实现 `org.freedesktop.IBus.Engine` D-Bus 接口。
//!
//! librush 的 `Engine::new` 把对象路径写死为 `/Engine/1`，多实例时后续注册静默
//! 失败（zbus 对重复路径返回 `Ok(false)`，不报错）。这里不用它的 `Engine`，
//! 自己注册到递增路径；信号仍走 `IBusEngineBackend`（只依赖 `SignalEmitter`，
//! 与注册路径无关），daemon 按 `org.freedesktop.IBus.Engine` 接口名监听。

use librush::ibus::xkeysym::{KeyCode, Keysym};
use librush::ibus::{IBusEngine, IBusModifierState};
use zbus::fdo;
use zbus::interface;
use zbus::object_server::{ObjectServer, SignalEmitter};
use zbus::zvariant::Value;

use crate::engine::WindIbusEngine;

/// `FocusInId` 的 GTK 客户端名形如 `gtk3-im:firefox`；其余类型不能保证后缀是应用名。
fn app_from_client(client: &str) -> Option<String> {
    ["gtk-im:", "gtk3-im:", "gtk4-im:"]
        .iter()
        .find_map(|prefix| client.strip_prefix(prefix))
        .filter(|app| !app.is_empty())
        .map(str::to_string)
}

/// IBusText 的 D-Bus 结构为 `(sa{sv}sv)`，文本是第三个字段。
fn ibus_text_string(value: &Value<'_>) -> Option<String> {
    let Value::Structure(structure) = value else {
        return None;
    };
    let fields = structure.fields();
    let Some(Value::Str(kind)) = fields.first() else {
        return None;
    };
    if kind.as_str() != "IBusText" {
        return None;
    }
    match fields.get(2) {
        Some(Value::Str(text)) => Some(text.to_string()),
        _ => None,
    }
}

/// D-Bus 引擎接口对象：把 daemon 的方法调用委托给 `WindIbusEngine`。
pub struct EngineIface {
    inner: WindIbusEngine,
}

impl EngineIface {
    pub fn new(id: u32) -> Self {
        Self {
            inner: WindIbusEngine::new(id),
        }
    }
}

#[interface(name = "org.freedesktop.IBus.Engine")]
impl EngineIface {
    async fn process_key_event(
        &mut self,
        #[zbus(signal_emitter)] se: SignalEmitter<'_>,
        #[zbus(object_server)] server: &ObjectServer,
        keyval: u32,
        keycode: u32,
        state: u32,
    ) -> fdo::Result<bool> {
        self.inner
            .process_key_event(
                se,
                server,
                Keysym::from(keyval),
                KeyCode::from(keycode),
                IBusModifierState::new_with_raw_value(state),
            )
            .await
    }

    async fn set_cursor_location(
        &mut self,
        #[zbus(signal_emitter)] se: SignalEmitter<'_>,
        #[zbus(object_server)] server: &ObjectServer,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
    ) -> fdo::Result<()> {
        self.inner.set_cursor_location(se, server, x, y, w, h).await
    }

    async fn focus_in(
        &mut self,
        #[zbus(signal_emitter)] se: SignalEmitter<'_>,
        #[zbus(object_server)] server: &ObjectServer,
    ) -> fdo::Result<()> {
        self.inner.focus_in(se, server).await
    }

    async fn focus_out(
        &mut self,
        #[zbus(signal_emitter)] se: SignalEmitter<'_>,
        #[zbus(object_server)] server: &ObjectServer,
    ) -> fdo::Result<()> {
        self.inner.focus_out(se, server).await
    }

    async fn reset(
        &mut self,
        #[zbus(signal_emitter)] se: SignalEmitter<'_>,
        #[zbus(object_server)] server: &ObjectServer,
    ) -> fdo::Result<()> {
        self.inner.reset(se, server).await
    }

    async fn enable(
        &mut self,
        #[zbus(signal_emitter)] se: SignalEmitter<'_>,
        #[zbus(object_server)] server: &ObjectServer,
    ) -> fdo::Result<()> {
        self.inner.enable(se, server).await
    }

    async fn disable(
        &mut self,
        #[zbus(signal_emitter)] se: SignalEmitter<'_>,
        #[zbus(object_server)] server: &ObjectServer,
    ) -> fdo::Result<()> {
        self.inner.disable(se, server).await
    }

    async fn candidate_clicked(
        &mut self,
        #[zbus(signal_emitter)] se: SignalEmitter<'_>,
        #[zbus(object_server)] server: &ObjectServer,
        index: u32,
        button: u32,
        state: u32,
    ) -> fdo::Result<()> {
        self.inner
            .candidate_clicked(se, server, index, button, state)
            .await
    }

    async fn page_up(
        &mut self,
        #[zbus(signal_emitter)] se: SignalEmitter<'_>,
        #[zbus(object_server)] server: &ObjectServer,
    ) -> fdo::Result<()> {
        self.inner.page_up(se, server).await
    }

    async fn page_down(
        &mut self,
        #[zbus(signal_emitter)] se: SignalEmitter<'_>,
        #[zbus(object_server)] server: &ObjectServer,
    ) -> fdo::Result<()> {
        self.inner.page_down(se, server).await
    }

    async fn cursor_up(
        &mut self,
        #[zbus(signal_emitter)] se: SignalEmitter<'_>,
        #[zbus(object_server)] server: &ObjectServer,
    ) -> fdo::Result<()> {
        self.inner.cursor_up(se, server).await
    }

    async fn cursor_down(
        &mut self,
        #[zbus(signal_emitter)] se: SignalEmitter<'_>,
        #[zbus(object_server)] server: &ObjectServer,
    ) -> fdo::Result<()> {
        self.inner.cursor_down(se, server).await
    }

    // ── IBus 标准接口中的辅助方法：本前端不实现，空操作 ──

    fn set_capabilities(&mut self, _caps: u32) -> fdo::Result<()> {
        Ok(())
    }
    fn property_activate(&mut self, _name: String, _state: u32) -> fdo::Result<()> {
        Ok(())
    }
    fn property_show(&mut self, _name: String) -> fdo::Result<()> {
        Ok(())
    }
    fn property_hide(&mut self, _name: String) -> fdo::Result<()> {
        Ok(())
    }
    async fn focus_in_id(
        &mut self,
        #[zbus(signal_emitter)] _se: SignalEmitter<'_>,
        #[zbus(object_server)] _server: &ObjectServer,
        _object_path: String,
        client: String,
    ) -> fdo::Result<()> {
        self.inner.focus_in_with_app(app_from_client(&client));
        Ok(())
    }
    async fn focus_out_id(
        &mut self,
        #[zbus(signal_emitter)] se: SignalEmitter<'_>,
        #[zbus(object_server)] server: &ObjectServer,
        _object_path: String,
    ) -> fdo::Result<()> {
        self.inner.focus_out(se, server).await
    }
    fn set_surrounding_text(
        &mut self,
        text: Value,
        cursor_pos: u32,
        anchor_pos: u32,
    ) -> fdo::Result<()> {
        if let Some(text) = ibus_text_string(&text) {
            self.inner
                .set_surrounding_text(text, cursor_pos, anchor_pos);
        } else {
            tracing::debug!("忽略无法解析的 IBus surrounding text");
        }
        Ok(())
    }
    fn panel_extension_received(&mut self, _event: Value) -> fdo::Result<()> {
        Ok(())
    }
    fn panel_extension_register_keys(&mut self, _data: Value) -> fdo::Result<()> {
        Ok(())
    }
    fn process_hand_writing_event(&mut self, _coordinates: Vec<f64>) -> fdo::Result<()> {
        Ok(())
    }
    fn cancel_hand_writing(&mut self, _n_strokes: u32) -> fdo::Result<()> {
        Ok(())
    }

    // ── 信号定义：与 librush 的 Engine 接口同名，供 introspection ──
    // 实际发送走 IBusEngineBackend（它内部调 librush 的 Engine::<T>::xxx，
    // 信号名与本接口一致，daemon 按接口名 + 信号名监听，与发送方类型无关）。

    #[zbus(signal)]
    async fn commit_text(se: &SignalEmitter<'_>, text: Value<'_>) -> zbus::Result<()>;
    #[zbus(signal)]
    async fn update_preedit_text(
        se: &SignalEmitter<'_>,
        text: Value<'_>,
        cursor_pos: u32,
        visible: bool,
        mode: u32,
    ) -> zbus::Result<()>;
    #[zbus(signal)]
    async fn update_lookup_table(
        se: &SignalEmitter<'_>,
        table: Value<'_>,
        visible: bool,
    ) -> zbus::Result<()>;
    #[zbus(signal)]
    async fn update_auxiliary_text(
        se: &SignalEmitter<'_>,
        text: Value<'_>,
        visible: bool,
    ) -> zbus::Result<()>;
    #[zbus(signal)]
    async fn register_properties(se: &SignalEmitter<'_>, props: Value<'_>) -> zbus::Result<()>;
    #[zbus(signal)]
    async fn update_property(se: &SignalEmitter<'_>, prop: Value<'_>) -> zbus::Result<()>;
    #[zbus(signal)]
    pub async fn delete_surrounding_text(
        se: &SignalEmitter<'_>,
        offset: i32,
        nchars: u32,
    ) -> zbus::Result<()>;
    #[zbus(signal)]
    pub async fn forward_key_event(
        se: &SignalEmitter<'_>,
        keyval: u32,
        keycode: u32,
        state: u32,
    ) -> zbus::Result<()>;
    #[zbus(signal)]
    async fn panel_extension(se: &SignalEmitter<'_>, data: Value<'_>) -> zbus::Result<()>;

    // ── 属性 ──

    #[zbus(property)]
    fn content_type(&self) -> (u32, u32) {
        self.inner.content_type()
    }
    #[zbus(property)]
    fn set_content_type(&mut self, t: (u32, u32)) -> fdo::Result<()> {
        self.inner.set_content_type(t.0, t.1);
        Ok(())
    }
    #[zbus(property)]
    fn focus_id(&self) -> bool {
        true
    }
    #[zbus(property)]
    fn active_surrounding_text(&self) -> bool {
        true
    }
}

#[cfg(test)]
#[path = "engine_iface_tests.rs"]
mod tests;
