use super::*;

/// 直接拼 [`MobileCore`]：`MobileCore::new` 要挂环境变量与默认目录，测这几个口用不着。
/// ⚠️ 目录名带 pid：多会话并行跑测试时固定名会互删夹具。
fn core(tag: &str, meta: Option<&str>) -> (MobileCore, std::path::PathBuf) {
    let user = std::env::temp_dir().join(format!("wind_mobile_uw_{tag}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&user);
    std::fs::create_dir_all(&user).unwrap();
    if let Some(m) = meta {
        std::fs::write(user.join("meta.toml"), m).unwrap();
    }
    let (coord, _rx) =
        Coordinator::new_session(Config::default(), None, Some(&user), InputProfile::mobile());
    let core = MobileCore {
        coord,
        warming: Arc::new(AtomicBool::new(false)),
        data_dir: user.clone(),
        auto_spaced: AtomicBool::new(false),
        auto_space: AtomicBool::new(true),
        touch_quick_trigger: AtomicBool::new(false),
        touch_bindings: Default::default(),
    };
    (core, user)
}

#[test]
fn add_list_search_remove_clear() {
    let (m, dir) = core("crud", None);
    m.user_word_add("pinyin", "ni hao", "你好").unwrap();
    m.user_word_add("pinyin", "wo men", "我们").unwrap();

    let page = m.user_words("pinyin", "", 0, 50);
    assert_eq!(page.total, 2);
    assert_eq!(
        page.items[0],
        UserWord {
            code: "ni hao".into(),
            text: "你好".into(),
            weight: USER_WORD_ADD_WEIGHT,
        },
        "显示码带音节空格、权重取桌面加词默认值"
    );

    let hits = m.user_words("pinyin", "们", 0, 50);
    assert_eq!((hits.total, hits.items[0].text.as_str()), (1, "我们"));

    // 列表给的显示码原样回传即可删掉
    m.user_word_remove("pinyin", &page.items[0].code, "你好")
        .unwrap();
    assert_eq!(m.user_words("pinyin", "", 0, 50).total, 1);

    assert_eq!(m.user_words_clear("pinyin"), Ok(1));
    assert_eq!(m.user_words("pinyin", "", 0, 50), UserWordPage::default());
    let _ = std::fs::remove_dir_all(dir);
}

/// 预览走候选同一条求值：日期模板按此刻展开、组展开成各项、纯文本原样。
#[test]
fn phrase_preview_expands_like_a_candidate() {
    use chrono::TimeZone;
    let now = chrono::Local
        .with_ymd_and_hms(2026, 10, 21, 9, 5, 0)
        .unwrap();
    assert_eq!(
        phrase_preview("date", "$Y年$M月$D日", now),
        "2026年10月21日"
    );
    assert_eq!(phrase_preview("dz", "北京市朝阳区", now), "北京市朝阳区");
    assert_eq!(
        phrase_preview("zzhf", r#"$SS("常用回复", "好的", "收到")"#, now),
        "好的 · 收到",
        "组打全码时展开成各项"
    );
    assert_eq!(
        phrase_preview("x", r#"$SS("g", "1", "2", "3", "4", "5")"#, now),
        "1 · 2 · 3 · 4 · …",
        "多了只列前几个"
    );
}

/// 命令短语：加 / 列 / 开关 / 删用户短语；只读时拒写。系统短语的叠加与默认开关语义在
/// wind-store 的测试里验，这里只验门面这一层。
#[test]
fn phrase_add_list_toggle_remove() {
    let (m, dir) = core("phrases", None);
    m.phrase_add(" dz ", " 北京市朝阳区 ").unwrap();
    let mine = |m: &MobileCore| {
        m.phrases()
            .into_iter()
            .filter(|p| p.code == "dz")
            .collect::<Vec<_>>()
    };
    assert_eq!(
        mine(&m),
        [Phrase {
            code: "dz".into(),
            text: "北京市朝阳区".into(),
            enabled: true,
            is_system: false,
            preview: "北京市朝阳区".into(),
            group: String::new(),
        }],
        "编码与内容去掉首尾空白、默认启用、归属用户"
    );
    m.phrase_set_enabled("dz", "北京市朝阳区", false).unwrap();
    assert!(!mine(&m)[0].enabled);
    m.phrase_remove("dz", "北京市朝阳区").unwrap();
    assert!(mine(&m).is_empty());
    assert!(m.phrase_add("dz", "  ").is_err(), "空内容拒收");
    let _ = std::fs::remove_dir_all(dir);
}

/// 带随包短语组的核心：`builtin` 是组文件（id, 正文），放进临时数据目录。
fn core_with_groups(tag: &str, builtin: &[(&str, &str)]) -> (MobileCore, std::path::PathBuf) {
    let root = std::env::temp_dir().join(format!("wind_mobile_pg_{tag}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let (data, user) = (root.join("data"), root.join("user"));
    std::fs::create_dir_all(data.join("phrases")).unwrap();
    std::fs::create_dir_all(&user).unwrap();
    for (id, body) in builtin {
        std::fs::write(data.join(format!("phrases/{id}.phrases.toml")), body).unwrap();
    }
    let (coord, _rx) = Coordinator::new_session(
        Config::default(),
        Some(&data),
        Some(&user),
        InputProfile::mobile(),
    );
    let core = MobileCore {
        coord,
        warming: Arc::new(AtomicBool::new(false)),
        data_dir: data,
        auto_spaced: AtomicBool::new(false),
        auto_space: AtomicBool::new(true),
        touch_quick_trigger: AtomicBool::new(false),
        touch_bindings: Default::default(),
    };
    (core, root)
}

/// 打一串码，返回候选文本，再 Esc 清掉。
fn typed(m: &MobileCore, code: &str) -> Vec<String> {
    for ch in code.chars() {
        dispatch_key(&m.coord, ch.to_ascii_uppercase() as u32, 0);
    }
    let items = m.candidates(0, 50).items;
    dispatch_key(&m.coord, 0x1B, 0);
    items
}

const ADDR: &str =
    "name = \"地址\"\n[[phrases]]\ncode = 'dzgs'\ntext = '公司地址'\nweight = 1000\n";
const DESKTOP_ONLY: &str = "name = \"桌面\"\n[[phrases]]\ncode = 'dkdk'\ntext = '桌面项'\nweight = 1000\nplatform = 'windows'\n";

/// 系统短语组：列表、条目归属、整组开关真的落到输入、恢复默认把随包组开回来。
#[test]
fn phrase_group_toggle_reaches_input_and_restore_reopens() {
    let (m, dir) = core_with_groups("group", &[("addr", ADDR), ("desk", DESKTOP_ONLY)]);
    let groups = m.phrase_groups();
    assert_eq!(
        groups,
        [PhraseGroup {
            id: "addr".into(),
            label: "地址".into(),
            builtin: true,
            enabled: true,
            entries: 1,
            off_schemas: vec![],
            broken: false,
        }],
        "本平台一条都没有的随包组不列"
    );
    let p = m.phrases().into_iter().find(|p| p.code == "dzgs").unwrap();
    assert_eq!((p.is_system, p.group.as_str()), (true, "addr"));
    assert!(typed(&m, "dzgs").contains(&"公司地址".to_string()));

    m.phrase_group_set_enabled("addr", false).unwrap();
    assert!(!m.phrase_groups()[0].enabled);
    assert!(!typed(&m, "dzgs").contains(&"公司地址".to_string()));
    assert!(m.phrase_group_set_enabled("nope", true).is_err());

    m.phrases_restore_defaults().unwrap();
    assert!(m.phrase_groups()[0].enabled);
    assert!(typed(&m, "dzgs").contains(&"公司地址".to_string()));
    let _ = std::fs::remove_dir_all(dir);
}

/// 用户短语分库：默认库恒在最前；分库条目增删开关与整库开关都立即作用于输入。
#[test]
fn phrase_lib_entries_and_toggle_reach_input() {
    let (m, dir) = core("libs", None);
    assert_eq!(m.phrase_libs().len(), 1, "没有分库时只有默认库");
    {
        use wind_coordinator::web_host::WebDataHost;
        let store = m.coord.user_store().unwrap();
        store.create_phrase_lib("工作").unwrap();
    }

    m.phrase_lib_add("工作", " gsdh ", " 公司电话 ").unwrap();
    assert!(m.phrase_lib_add("工作", "gsdh", " ").is_err());
    assert!(m.phrase_lib_add("没有", "a", "b").is_err());
    let hit = |m: &MobileCore| typed(m, "gsdh").contains(&"公司电话".to_string());
    assert!(hit(&m));
    let e = m.phrase_lib_entries("工作").unwrap();
    assert_eq!(
        (e.len(), e[0].code.as_str(), e[0].enabled),
        (1, "gsdh", true)
    );
    assert!(
        m.phrases().iter().all(|p| p.code != "gsdh"),
        "分库条目不混进默认库列表"
    );
    let libs = m.phrase_libs();
    assert_eq!((libs[0].name.as_str(), libs[0].entries), ("", 0));
    assert_eq!((libs[1].name.as_str(), libs[1].entries), ("工作", 1));

    m.phrase_lib_set_enabled("工作", false).unwrap();
    assert!(!m.phrase_libs()[1].enabled);
    assert!(!hit(&m));
    m.phrase_lib_set_enabled("工作", true).unwrap();
    assert!(hit(&m));

    m.phrase_lib_entry_set_enabled("工作", "gsdh", "公司电话", false)
        .unwrap();
    assert!(!hit(&m));
    m.phrase_lib_entry_set_enabled("工作", "gsdh", "公司电话", true)
        .unwrap();
    m.phrase_lib_remove("工作", "gsdh", "公司电话").unwrap();
    assert!(m.phrase_lib_entries("工作").unwrap().is_empty());

    // 默认库也能整库关
    m.phrase_add("dz", "北京市朝阳区").unwrap();
    assert!(typed(&m, "dz").contains(&"北京市朝阳区".to_string()));
    m.phrase_lib_set_enabled("", false).unwrap();
    assert!(!m.phrase_libs()[0].enabled);
    assert!(!typed(&m, "dz").contains(&"北京市朝阳区".to_string()));
    let _ = std::fs::remove_dir_all(dir);
}

/// 暂停学习只是转发：开关落到协调器上（学习路径的覆盖在 wind-coordinator 的
/// `tests/learning_suspended.rs` 验）。
#[test]
fn learning_suspended_forwards_to_coordinator() {
    let (m, dir) = core("suspend", None);
    assert!(!m.coord.learning_suspended(), "默认不暂停");
    m.set_learning_suspended(true);
    assert!(m.coord.learning_suspended());
    m.set_learning_suspended(false);
    assert!(!m.coord.learning_suspended());
    let _ = std::fs::remove_dir_all(dir);
}

/// 只读模式：写口带着原因拒绝；读口照约定返回空页（不 panic）。
#[test]
fn readonly_rejects_writes_with_reason() {
    let (m, dir) = core("ro", Some("format_version = 99\ndir_id = \"x\"\n"));
    let err = m.user_word_add("pinyin", "ni hao", "你好").unwrap_err();
    assert!(err.contains("99"), "要把只读原因交给用户: {err}");
    assert!(m.user_word_remove("pinyin", "ni hao", "你好").is_err());
    assert!(m.user_words_clear("pinyin").is_err());
    assert_eq!(m.user_words("pinyin", "", 0, 50), UserWordPage::default());
    assert!(m.phrase_add("dz", "地址").is_err(), "短语写入同样受只读闸");
    assert!(m.phrase_lib_set_enabled("", false).is_err());
    assert!(m.phrase_group_set_enabled("datetime", false).is_err());
    let _ = std::fs::remove_dir_all(dir);
}
