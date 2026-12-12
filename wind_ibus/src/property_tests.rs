//! `property.rs` 的序列化布局测试。
//!
//! 布局一旦写错，IBus 会静默丢弃属性或整个引擎的 RegisterProperties，顶栏就不显示状态，
//! 所以这里把 D-Bus 签名与关键字段钉住。

use super::*;

#[test]
fn property_layout_matches_ibus_signature() {
    assert_eq!(
        input_mode_property(true).value_signature().to_string(),
        "(sa{sv}suvsvbbuvv)"
    );
    assert_eq!(
        input_mode_prop_list(true).value_signature().to_string(),
        "(sa{sv}av)"
    );
}

#[test]
fn property_key_is_input_mode() {
    let Value::Structure(prop) = input_mode_property(false) else {
        panic!("IBusProperty 应为结构体");
    };
    let fields = prop.fields();
    // 第 3 个字段是 key（前两个是序列化头）。
    let Value::Str(key) = &fields[2] else {
        panic!("key 应为字符串");
    };
    assert_eq!(key.as_str(), "InputMode");
}
