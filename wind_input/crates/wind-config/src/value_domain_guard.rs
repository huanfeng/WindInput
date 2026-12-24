//! 守门元测试：**用户手写 TOML 里的任何一个字符串值写错，都不许让整份配置失效**。
//!
//! `try_into::<T>()` 整份一次性反序列化：字符串枚举写了值域外的值，整个 `T` 就 `Err`，
//! 调用方通常当成「这份文件不存在」，用户看到的是完全没反应。
//!
//! 必须是遍历式元测试：遍历 `T::default()` 序列化出的每一个字符串叶子，新增字段自动进入
//! 覆盖范围，忘了挂容错就会红，不靠人记得。
//!
//! # 两档合格线
//!
//! | 档 | 判据 | 适用 |
//! |---|---|---|
//! | 字段级容错（严） | 换成非法值后整份仍反序列化成功 | 调用方没有段级降级的类型 |
//! | 段级降级可救（宽） | 整份失败，但 `probe_and_patch` 探得出毒且回落后成功 | 已接段级降级的 `Config` / `Schema` |
//!
//! 宽档不是及格线而是兜底（同段其它设置会一起回落）。名单已清零，[`assert_no_regression`]
//! 把它钉成硬断言；再次非空时的修法是给那个字段挂容错，不是登记豁免。

use crate::app_compat::AppCompatFile;
use crate::config::Config;
use crate::schema::Schema;
use crate::section_fallback::probe_and_patch;
use serde::Serialize;
use serde::de::DeserializeOwned;

/// 探针值：一个绝不会落在任何枚举值域里、也不像路径/字体名的字符串。
const POISON: &str = "__wind_invalid_value__";

/// 收集所有**字符串叶子**的点分路径。
///
/// 数组要下钻（`apps[0].smart_method` 这类枚举只住在数组元素里，`Vec::default()` 是空的、
/// 扫不到），路径里用 `[i]` 表示下标；改写时按同一套路径回填。
fn string_leaf_paths(v: &toml::Value, prefix: &mut Vec<String>, out: &mut Vec<Vec<String>>) {
    match v {
        toml::Value::Table(t) => {
            for (k, sub) in t {
                prefix.push(k.clone());
                string_leaf_paths(sub, prefix, out);
                prefix.pop();
            }
        }
        toml::Value::Array(a) => {
            for (i, sub) in a.iter().enumerate() {
                prefix.push(format!("[{i}]"));
                string_leaf_paths(sub, prefix, out);
                prefix.pop();
            }
        }
        toml::Value::String(_) => out.push(prefix.clone()),
        _ => {}
    }
}

/// 按 [`string_leaf_paths`] 产出的路径把该处的值换成 `POISON`。
fn poison_at(root: &mut toml::Value, path: &[String]) -> bool {
    let Some((last, parents)) = path.split_last() else {
        return false;
    };
    let mut cur = root;
    for seg in parents {
        cur = match seg.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            Some(idx) => match idx
                .parse::<usize>()
                .ok()
                .and_then(|i| cur.as_array_mut().and_then(|a| a.get_mut(i)))
            {
                Some(v) => v,
                None => return false,
            },
            None => match cur.get_mut(seg) {
                Some(v) => v,
                None => return false,
            },
        };
    }
    match last.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
        Some(idx) => match idx
            .parse::<usize>()
            .ok()
            .and_then(|i| cur.as_array_mut().and_then(|a| a.get_mut(i)))
        {
            Some(slot) => {
                *slot = toml::Value::String(POISON.into());
                true
            }
            None => false,
        },
        None => match cur.as_table_mut() {
            Some(t) => {
                t.insert(last.clone(), toml::Value::String(POISON.into()));
                true
            }
            None => false,
        },
    }
}

/// 一个字符串叶子被写成非法值后的结局。
#[derive(Debug, PartialEq, Eq)]
enum Verdict {
    /// 整份仍反序列化成功——字段级容错（或该字段本就接受任意字符串）。
    Tolerated,
    /// 整份失败，但段级降级探得出毒并回落成功。
    SalvagedBySection,
    /// 整份失败且段级降级也救不回来——用户会看到「整个文件/方案静默失效」。
    Fatal,
}

fn verdict_for<T>(seed: &toml::Value, path: &[String]) -> Verdict
where
    T: DeserializeOwned + Serialize + Default,
{
    let mut poisoned = seed.clone();
    if !poison_at(&mut poisoned, path) {
        // 回填不到的路径不参与判定（不该发生；发生了说明 `string_leaf_paths` 与
        // `poison_at` 对路径的理解不一致，宁可当作合格也不要给出假的红）。
        return Verdict::Tolerated;
    }
    if poisoned.clone().try_into::<T>().is_ok() {
        return Verdict::Tolerated;
    }
    let Ok(default_v) = toml::Value::try_from(T::default()) else {
        return Verdict::Fatal;
    };
    let patched = probe_and_patch::<T>(&poisoned, &default_v);
    if !patched.bad.is_empty() && patched.value.try_into::<T>().is_ok() {
        Verdict::SalvagedBySection
    } else {
        Verdict::Fatal
    }
}

/// 跑一遍某个类型的全部字符串叶子，返回 `(靠段级降级救回的路径, 致命路径)`。
fn scan<T>(seed: toml::Value) -> (Vec<String>, Vec<String>)
where
    T: DeserializeOwned + Serialize + Default,
{
    let mut paths = Vec::new();
    string_leaf_paths(&seed, &mut Vec::new(), &mut paths);
    let mut salvaged = Vec::new();
    let mut fatal = Vec::new();
    for p in &paths {
        let dotted = p.join(".").replace(".[", "[");
        match verdict_for::<T>(&seed, p) {
            Verdict::Tolerated => {}
            Verdict::SalvagedBySection => salvaged.push(dotted),
            Verdict::Fatal => fatal.push(dotted),
        }
    }
    salvaged.sort();
    fatal.sort();
    (salvaged, fatal)
}

/// `Config` 的种子：默认值即可（`Config::default()` 已含 `mix_modes` 等数组元素）。
fn config_seed() -> toml::Value {
    toml::Value::try_from(Config::default()).expect("Config::default 必须可序列化")
}

/// `Schema` 的种子：默认值即可——`[candidate]` / `[punct]` 在 `Schema::default()` 里是
/// 全默认的**子表**，序列化后带着键，扫得到。
///
/// 已知未覆盖：`dictionaries` / `encoder` 这类默认为空的字段，内部结构扫不到。往里加字符串
/// 枚举时，得照 `app_compat_seed` 的办法显式造一个元素，否则这条测试对它们恒绿。
fn schema_seed() -> toml::Value {
    toml::Value::try_from(Schema::default()).expect("Schema::default 必须可序列化")
}

/// `AppCompatFile` 的种子：一条**每个字段都会被序列化出来**的规则。
///
/// 两个盲区必须显式补掉：`apps` 默认是空数组；规则字段几乎都带 `skip_serializing_if`，
/// 默认值序列化后键不出现。故把每个字段都填成会被写出来的值。新增字段漏补会被
/// [`app_compat_seed_covers_every_field`] 拦下。
fn app_compat_seed() -> toml::Value {
    use crate::app_compat::{
        AppCompatRule, CandidatePositionMode, FirstShowMode, InitialMode, StatusAnchor,
        StatusFallback, StatusPositionMode,
    };
    use crate::config::SmartMethod;
    let rule = AppCompatRule {
        process: "seed.exe".to_string(),
        comment: "seed".to_string(),
        disabled: true,
        caret_use_top: true,
        stale_probe_guard: true,
        host_render: true,
        caret_offset_x: 1,
        caret_offset_y: 2,
        candidate_x: 3,
        candidate_y: 4,
        status_x: 5,
        status_y: 6,
        first_show_mode: Some(FirstShowMode::default()),
        initial_mode: Some(InitialMode::Chinese),
        initial_punct: Some(InitialMode::Chinese),
        initial_timing: Some(crate::app_compat::InitialTiming::FirstEntry),
        smart_method: Some(SmartMethod::default()),
        auto_pair: Some(true),
        pair_via_comp: Some(false),
        auto_spacing: Some(true),
        password_force_english: Some(true),
        schema: Some("pinyin".to_string()),
        composition_start_pair_guard: Some(true),
        pin_anchor_when_start_drifts: Some(true),
        candidate_position_mode: Some(CandidatePositionMode::Fixed),
        status_position_mode: Some(StatusPositionMode::Anchor(StatusAnchor::ScreenCenter)),
        status_fallback_position: Some(StatusFallback::Hide),
        status_display_mode: Some(crate::app_compat::StatusDisplayMode::Always),
        ignore_host_ime_switch: Some(true),
        host_drawn_candidates: Some(true),
        launch_by_service: Some(true),
        composition_placeholder: Some(crate::app_compat::PlaceholderChar::Blank),
        assoc_placeholder: Some(crate::app_compat::AssocPlaceholder::None),
        syllable_separator: Some(crate::app_compat::SyllableSeparator::None),
        multiline_commit: Some(crate::app_compat::MultilineCommit::Paste),
    };
    let file = AppCompatFile {
        apps: vec![rule],
        ..Default::default()
    };
    toml::Value::try_from(file).expect("AppCompatFile 必须可序列化")
}

/// 种子里那条规则（键 → 值）。
fn seed_rule() -> toml::map::Map<String, toml::Value> {
    app_compat_seed()
        .get("apps")
        .and_then(|a| a.as_array())
        .and_then(|a| a.first())
        .and_then(|r| r.as_table())
        .cloned()
        .expect("种子里必须有一条规则")
}

/// `AppCompatRule` 的全部字段名，取自 **serde derive 生成的字段表**（`deserialize_struct`
/// 的 `fields` 参数）——与反序列化实际认的键同源，不扫源码、不依赖排版。
fn app_compat_rule_fields() -> &'static [&'static str] {
    use serde::de::{Deserializer, Error as _, Visitor};
    type E = serde::de::value::Error;

    /// 只为截获 `fields` 的探针：记下字段表后立即报错退出。
    struct Probe<'a>(&'a mut &'static [&'static str]);
    impl<'de> Deserializer<'de> for Probe<'_> {
        type Error = E;
        fn deserialize_any<V: Visitor<'de>>(self, _: V) -> Result<V::Value, E> {
            Err(E::custom("probe"))
        }
        fn deserialize_struct<V: Visitor<'de>>(
            self,
            _: &'static str,
            fields: &'static [&'static str],
            _: V,
        ) -> Result<V::Value, E> {
            *self.0 = fields;
            Err(E::custom("probe"))
        }
        serde::forward_to_deserialize_any! {
            bool i8 i16 i32 i64 i128 u8 u16 u32 u64 u128 f32 f64 char str string bytes
            byte_buf option unit unit_struct newtype_struct seq tuple tuple_struct map enum
            identifier ignored_any
        }
    }
    let mut fields: &'static [&'static str] = &[];
    let _ =
        <crate::app_compat::AppCompatRule as serde::Deserialize>::deserialize(Probe(&mut fields));
    fields
}

/// 守 [`app_compat_seed`] 的覆盖率：`AppCompatRule` 的每个字段都必须出现在种子序列化的
/// 产物里，否则 [`compat_toml_survives_any_single_bad_string`] 与
/// [`compat_rule_any_field_wrong_type_does_not_sink_the_file`] 会**假绿**——扫不到的字段
/// 永远不会被投毒，测试照常通过。
#[test]
fn app_compat_seed_covers_every_field() {
    let fields = app_compat_rule_fields();
    assert!(fields.len() >= 20, "字段表截获失灵：{fields:?}");
    let rule = seed_rule();
    let missing: Vec<&str> = fields
        .iter()
        .copied()
        .filter(|f| !rule.contains_key(*f))
        .collect();
    assert!(
        missing.is_empty(),
        "AppCompatRule 新增了字段但没进 app_compat_seed（或种子值恰好被 skip_serializing_if \
         省略），这些字段不会被投毒、守门测试会假绿：{missing:?}"
    );
}

/// `AppCompatRule` 的**任何一个字段**写成错误类型（bool 写成字符串/整数、整数写成字符串/
/// 浮点/越界、字符串写成整数/布尔/数组/表）都**不得**让整份 compat.toml 失效：只让该字段
/// 回落「未配置」，同文件其它规则照常生效。
///
/// 字段表取自种子序列化出的键，新增字段自动覆盖。`load_file` 没有段级降级，漏一个字段
/// 就会让一个类型错使所有规则静默失效。
///
/// `process` 是主键，语义不同：类型错 ⇒ **本条规则作废**（不套给任何进程），见 `de_process`。
#[test]
fn compat_rule_any_field_wrong_type_does_not_sink_the_file() {
    use crate::app_compat::AppCompat;

    const OTHER: &str = "[[apps]]\nprocess = \"other.exe\"\nauto_pair = false\n";
    let other_still_works = |compat: &AppCompat, ctx: &str| {
        assert_eq!(
            compat.get_rule("other.exe").and_then(|r| r.auto_pair),
            Some(false),
            "{ctx}: 同文件其它规则必须照常生效"
        );
    };

    let rule = seed_rule();
    for (field, v) in &rule {
        let bads: &[&str] = match v {
            toml::Value::Boolean(_) => &[r#""yes""#, "1", "[true]"],
            toml::Value::Integer(_) => &[r#""12""#, "1.5", "true", "[1]", "4294967296"],
            toml::Value::String(_) => &["1", "true", r#"["x"]"#, "{ a = 1 }"],
            other => panic!("种子里 {field} 是新的值类型 {other:?}，给它补一组错误类型的注入值"),
        };
        for bad in bads {
            let ctx = format!("{field} = {bad}");
            let text = if field == "process" {
                format!("[[apps]]\nprocess = {bad}\nauto_pair = true\n\n{OTHER}")
            } else {
                format!("[[apps]]\nprocess = \"typo.exe\"\n{field} = {bad}\n\n{OTHER}")
            };
            // 走生产路径（解析 → 清理 → 叠加 → 反序列化），而不是直接反序列化结构体。
            let compat = AppCompat::from_single_layer_text(&text);
            other_still_works(&compat, &ctx);
            if field == "process" {
                assert!(
                    compat.get_rule("").is_none(),
                    "{ctx}: 进程名认不出的规则必须作废，不得以空名进查找表"
                );
                continue;
            }
            let typo = toml::Value::try_from(
                compat
                    .get_rule("typo.exe")
                    .unwrap_or_else(|| panic!("{ctx}: 只写错一个字段，本条规则不得作废")),
            )
            .unwrap();
            assert!(
                typo.get(field).is_none(),
                "{ctx}: 认不出 = 没配过，实际 {typo:?}"
            );
        }
    }

    // 正常值不受影响：种子本身往返一遍逐键不变（容错函数不得吞掉合法值）。
    let back: AppCompatFile = app_compat_seed().try_into().expect("种子必须可反序列化");
    let back = toml::Value::try_from(&back.apps[0]).unwrap();
    assert_eq!(back.as_table(), Some(&rule), "合法值往返必须逐键不变");
}

/// `fatal`（整份静默失效）永远不许有；`salvaged`（靠段级降级救回、同段设置一起回落）
/// 已清零，也钉成硬断言，新增字段漏挂容错会红。修法是挂 `deserialize_with`，不是加豁免。
fn assert_no_regression(kind: &str, salvaged: &[String], fatal: &[String]) {
    assert!(
        fatal.is_empty(),
        "{kind} 里这些键写错会让整份配置/整个方案静默失效（段级降级也救不回）：{fatal:#?}"
    );
    assert!(
        salvaged.is_empty(),
        "{kind} 里这些键只能靠段级降级救回——写错一个键会连累同段其它设置一起回落默认值。\
         给它们挂 `#[serde(deserialize_with = \"crate::tolerant_de::tolerant\")]`：{salvaged:#?}"
    );
}

#[test]
fn config_toml_survives_any_single_bad_string() {
    let (salvaged, fatal) = scan::<Config>(config_seed());
    assert_no_regression("config.toml", &salvaged, &fatal);
}

#[test]
fn schema_toml_survives_any_single_bad_string() {
    let (salvaged, fatal) = scan::<Schema>(schema_seed());
    assert_no_regression("方案文件", &salvaged, &fatal);
}

#[test]
fn compat_toml_survives_any_single_bad_string() {
    let (salvaged, fatal) = scan::<AppCompatFile>(app_compat_seed());
    // `app_compat::load_file` 目前**没有**段级降级：解析失败就整份 compat.toml 丢掉。
    // 故这里两类都不许有——必须是字段级容错。
    assert!(
        fatal.is_empty() && salvaged.is_empty(),
        "compat.toml 没有段级降级，这些键写错会让**整份文件**失效，必须加字段级容错：\
         fatal={fatal:#?} salvaged={salvaged:#?}"
    );
}
