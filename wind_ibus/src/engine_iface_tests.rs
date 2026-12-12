//! IBus 宿主上下文 D-Bus 值的解析测试。

use super::*;
use std::collections::HashMap;
use zbus::zvariant::Structure;

fn text_value(kind: &str, text: &str) -> Value<'static> {
    let attrs = Structure::from((
        "IBusAttrList",
        HashMap::<String, Value<'static>>::new(),
        Vec::<Value<'static>>::new(),
    ));
    Value::new(Structure::from((
        kind.to_string(),
        HashMap::<String, Value<'static>>::new(),
        text.to_string(),
        Value::new(attrs),
    )))
}

#[test]
fn gtk_client_names_expose_app_without_inventing_one() {
    assert_eq!(
        app_from_client("gtk3-im:firefox").as_deref(),
        Some("firefox")
    );
    assert_eq!(
        app_from_client("gtk4-im:gnome-text-editor").as_deref(),
        Some("gnome-text-editor")
    );
    assert_eq!(app_from_client("gtk-im:gedit").as_deref(), Some("gedit"));
    for client in [
        "gtk3-im:",
        "xim",
        "QIBusInputContext",
        "gnome-shell",
        "fake",
    ] {
        assert_eq!(app_from_client(client), None, "client={client}");
    }
}

#[test]
fn ibus_text_reads_only_the_text_field() {
    let value = text_value("IBusText", "a1😊");
    assert_eq!(ibus_text_string(&value).as_deref(), Some("a1😊"));
    assert_eq!(ibus_text_string(&text_value("Other", "x")), None);
    assert_eq!(ibus_text_string(&Value::new("plain")), None);
}
