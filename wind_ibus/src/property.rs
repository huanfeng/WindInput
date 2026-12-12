//! IBusProperty / IBusPropList 的 D-Bus 序列化。
//!
//! librush 只提供信号发送，不提供 `IBusProperty` 构造器，这里按 IBus 的
//! `ibus_serializable_serialize` 布局手工组 `zvariant::Value`：
//! IBusProperty `(sa{sv}suvsvbbuvv)`，IBusPropList `(sa{sv}av)`。
//!
//! 关键约定：属性 key 必须是 `InputMode`（大小写敏感）——GNOME 顶栏据此取
//! `symbol` 显示中英文状态（见 gnome-shell `InputSourceIndicator`）。

use std::collections::HashMap;

use zbus::object_server::SignalEmitter;
use zbus::zvariant::{Array, Structure, Value};

/// `org.freedesktop.IBus.Engine` 的信号接口名。
const ENGINE_INTERFACE: &str = "org.freedesktop.IBus.Engine";

/// `IBusPropType.MENU`。菜单型才能在属性列表里稳定携带子项 / 状态。
const PROP_TYPE_MENU: u32 = 3;
/// `IBusPropState.UNCHECKED`。
const PROP_STATE_UNCHECKED: u32 = 0;

/// IBusText `(sa{sv}sv)`：前两个字段是序列化头，正文加一个空的 IBusAttrList。
fn ibus_text(text: &str) -> Value<'static> {
    let attrs = Structure::from((
        "IBusAttrList",
        HashMap::<String, Value<'static>>::new(),
        Vec::<Value<'static>>::new(),
    ));
    let text = Structure::from((
        "IBusText",
        HashMap::<String, Value<'static>>::new(),
        text.to_string(),
        Value::new(attrs),
    ));
    Value::new(text)
}

/// `InputMode` 属性：`symbol` 是 GNOME 顶栏显示的一两个字（中 / A），
/// `icon` 供 ibus-ui-gtk3 这类面板使用，两者随中英模式同步变化。
pub fn input_mode_property(chinese: bool) -> Value<'static> {
    let (symbol, icon, label, tooltip) = if chinese {
        ("中", "windinput-zh", "中文", "切换到英文输入")
    } else {
        ("A", "windinput-en", "英文", "切换到中文输入")
    };
    let sub_props = Structure::from((
        "IBusPropList",
        HashMap::<String, Value<'static>>::new(),
        Vec::<Value<'static>>::new(),
    ));
    let property = Structure::from((
        "IBusProperty",
        HashMap::<String, Value<'static>>::new(),
        "InputMode",
        PROP_TYPE_MENU,
        ibus_text(label),
        icon,
        ibus_text(tooltip),
        true, // sensitive
        true, // visible
        PROP_STATE_UNCHECKED,
        Value::new(sub_props),
        ibus_text(symbol),
    ));
    Value::new(property)
}

/// `RegisterProperties` 用的属性列表（当前只有一个 InputMode）。
pub fn input_mode_prop_list(chinese: bool) -> Value<'static> {
    let props: Array = vec![input_mode_property(chinese)].into();
    let list = Structure::from((
        "IBusPropList",
        HashMap::<String, Value<'static>>::new(),
        props,
    ));
    Value::new(list)
}

/// librush 没有把这两个 UI 信号暴露成 trait 方法，直接按 D-Bus 信号发。
async fn emit(se: &SignalEmitter<'_>, member: &str, value: Value<'static>) -> zbus::Result<()> {
    se.connection()
        .emit_signal(None::<&str>, se.path(), ENGINE_INTERFACE, member, &(value,))
        .await
}

/// 引擎启用时登记属性列表，GNOME 顶栏从此有「中 / A」的位置。
pub async fn register_properties(se: &SignalEmitter<'_>, chinese: bool) -> zbus::Result<()> {
    emit(se, "RegisterProperties", input_mode_prop_list(chinese)).await
}

/// 中英模式变化时更新顶栏图标。
pub async fn update_property(se: &SignalEmitter<'_>, chinese: bool) -> zbus::Result<()> {
    emit(se, "UpdateProperty", input_mode_property(chinese)).await
}

#[cfg(test)]
#[path = "property_tests.rs"]
mod tests;
