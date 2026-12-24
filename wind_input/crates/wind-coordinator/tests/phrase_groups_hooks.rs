//! 短语组与协调器的衔接：随包组按资源层枚举、旧版单文件兼容、登记开关与按方案关闭进短语层、
//! 关组后单条修改保留、恢复默认、全量重载识别外部改动。
use std::path::{Path, PathBuf};
use std::sync::Arc;
use wind_config::Config;
use wind_coordinator::Coordinator;
use wind_coordinator::external_files::reload_dict_files;
use wind_coordinator::web_host::WebDataHost;
use wind_store::user_words::PHRASE_GROUPS_CHANGED;

struct Fx {
    dir: PathBuf,
    c: Arc<Coordinator>,
}

impl Drop for Fx {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

impl Fx {
    fn store(&self) -> Arc<wind_store::Store> {
        self.c.user_store().unwrap().clone()
    }
    fn changed(&self) {
        self.c
            .apply_user_text_changes(&[PHRASE_GROUPS_CHANGED.to_string()]);
    }
    fn texts(&self, code: &str) -> Vec<String> {
        self.c.debug_phrase_texts(code)
    }
}

fn write(p: &Path, s: &str) {
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, s).unwrap();
}

/// 数据目录 `<dir>/data` 由 `prep` 备好，再起带 store 的无头协调器。
fn fixture(tag: &str, prep: impl FnOnce(&Path)) -> Fx {
    let dir = std::env::temp_dir().join(format!("wind_pghooks_{tag}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let data = dir.join("data");
    std::fs::create_dir_all(&data).unwrap();
    prep(&data);
    let store = Arc::new(wind_store::Store::open(dir.join("u.redb")).unwrap());
    let c = Coordinator::new_headless_with_store(Config::default(), Some(&data), store);
    Fx { dir, c }
}

const DT: &str = "name = \"日期\"\n\n[[phrases]]\ncode = \"zzdt\"\ntext = \"日期一\"\n\n\
[[phrases]]\ncode = \"zzdt\"\ntext = \"日期关\"\nenabled = false\n\n\
[[phrases]]\ncode = \"zzdt\"\ntext = \"别平台\"\nplatform = \"no-such-platform\"\n";
const SYM: &str = "[[phrases]]\ncode = \"zzsy\"\ntext = \"符号\"\n";
const USER: &str = "name = \"装的\"\n\n[[phrases]]\ncode = \"zzus\"\ntext = \"用户组\"\n";

fn two_builtin(data: &Path) {
    write(&data.join("phrases/datetime.phrases.toml"), DT);
    write(&data.join("phrases/symbols.phrases.toml"), SYM);
}

/// 随包各组启动即进短语层（条目开关、平台过滤照旧）；系统条目带组 id。
#[test]
fn builtin_groups_load_at_startup() {
    let f = fixture("startup", two_builtin);
    assert_eq!(f.texts("zzdt"), ["日期一"]);
    assert_eq!(f.texts("zzsy"), ["符号"]);
    let groups: Vec<_> = f
        .store()
        .list_system_phrases()
        .unwrap()
        .into_iter()
        .map(|p| (p.code, p.group))
        .collect();
    assert!(groups.contains(&("zzsy".into(), "symbols".into())));
    assert!(groups.contains(&("zzdt".into(), "datetime".into())));
}

/// 旧版单文件（定制版、旧数据目录）作为 `system` 组参与，用户层组照常参与；
/// 与 `phrases/` 并存于安装层时它是升级残留，不接管。
#[test]
fn legacy_single_file_is_system_group_and_user_groups_still_load() {
    let legacy = |d: &Path| {
        write(
            &d.join("system.phrases.toml"),
            "[[phrases]]\ncode = \"zzlg\"\ntext = \"旧文件\"\n",
        )
    };
    let stale = fixture("legacy_stale", |d| {
        two_builtin(d);
        legacy(d);
    });
    assert!(stale.texts("zzlg").is_empty());
    assert_eq!(stale.texts("zzsy"), ["符号"]);

    let f = fixture("legacy", legacy);
    assert_eq!(f.texts("zzlg"), ["旧文件"]);
    assert_eq!(f.store().phrase_groups()[0].label, "系统短语");
    f.store()
        .import_phrase_group("mine", "", USER, None, true)
        .unwrap();
    f.changed();
    assert_eq!(f.texts("zzus"), ["用户组"]);
    let ids: Vec<_> = f
        .store()
        .phrase_groups()
        .into_iter()
        .map(|g| g.id)
        .collect();
    assert_eq!(ids, ["system", "mine"]);
}

/// 用户层文件缺登记 ⇒ 不生效；登记开启后生效，关掉又消失。
#[test]
fn user_group_needs_registration() {
    let f = fixture("user", two_builtin);
    let p = wind_store::phrase_groups::source_path(f.store().user_text_dir(), "mine");
    write(&p, USER);
    f.changed();
    assert!(f.texts("zzus").is_empty(), "手工放进来的先不生效");
    f.store().set_phrase_group_enabled("mine", true).unwrap();
    f.changed();
    assert_eq!(f.texts("zzus"), ["用户组"]);
    f.store().set_phrase_group_enabled("mine", false).unwrap();
    f.changed();
    assert!(f.texts("zzus").is_empty());
}

fn weight_of(f: &Fx, code: &str) -> i32 {
    f.store()
        .list_system_phrases()
        .unwrap()
        .into_iter()
        .find(|p| p.code == code)
        .unwrap()
        .weight
}

/// 关组后单条修改保留，再开仍在：关着的组的条目照样交给 store，同步不会把修改行当成「已删」清掉；
/// 开关组也不改内容哈希，不触发同步。
#[test]
fn disabling_group_keeps_entry_edits() {
    let f = fixture("keep", |d| {
        two_builtin(d);
        write(
            &d.join("phrases/symbols.phrases.toml"),
            &format!("{SYM}\n[[phrases]]\ncode = \"zzsy\"\ntext = \"符号二\"\n"),
        );
    });
    let st = f.store();
    st.update_phrase("zzsy", "符号", None, None, None, Some(4321))
        .unwrap();
    st.set_phrase_enabled("zzsy", "符号二", false).unwrap();
    st.set_phrase_group_enabled("symbols", false).unwrap();
    f.changed();
    assert!(f.texts("zzsy").is_empty());
    // 另一组文件变了：走一次同步
    let dt = f.dir.join("data/phrases/datetime.phrases.toml");
    write(
        &dt,
        &format!("{DT}\n[[phrases]]\ncode = \"zzdt\"\ntext = \"新增\"\n"),
    );
    f.changed();
    st.set_phrase_group_enabled("symbols", true).unwrap();
    f.changed();
    assert_eq!(f.texts("zzsy"), ["符号"], "单条关闭仍在");
    assert_eq!(weight_of(&f, "zzsy"), 4321, "权重修改仍在");
}

/// 同步只刷内容变了的组：装一个用户组、改另一组的文件，都不该重置这组的权重修改；
/// 这组自己的文件变了才回到文件值。
#[test]
fn sync_resets_only_changed_groups() {
    let f = fixture("partial", two_builtin);
    let st = f.store();
    st.update_phrase("zzsy", "符号", None, None, None, Some(55))
        .unwrap();
    st.import_phrase_group("mine", "", USER, None, true)
        .unwrap();
    f.changed();
    assert_eq!(weight_of(&f, "zzsy"), 55);
    let sym = f.dir.join("data/phrases/symbols.phrases.toml");
    write(
        &sym,
        &format!("{SYM}\n[[phrases]]\ncode = \"zzs2\"\ntext = \"新\"\n"),
    );
    f.changed();
    assert_eq!(weight_of(&f, "zzsy"), 1000);
}

/// 按方案关闭：当前方案在 off_schemas 里时不出、也不占码位；别的方案不受影响。
#[test]
fn registration_off_schemas_reach_phrase_layer() {
    let f = fixture("scope", two_builtin);
    let active = f.c.engine_mgr().active_schema_id();
    f.store()
        .set_phrase_group_scope("symbols", vec![active])
        .unwrap();
    f.changed();
    assert!(!f.c.debug_phrase_owns_code("zzsy"));
    f.store()
        .set_phrase_group_scope("symbols", vec!["no-such-schema".into()])
        .unwrap();
    f.changed();
    assert!(f.c.debug_phrase_owns_code("zzsy"));
}

/// 同 (编码, 文字) 出现在多个组：先到先得（随包在前）。
#[test]
fn duplicate_entry_goes_to_first_group() {
    let f = fixture("dup", |d| {
        write(&d.join("phrases/a.phrases.toml"), SYM);
        write(&d.join("phrases/b.phrases.toml"), SYM);
    });
    let sys = f.store().list_system_phrases().unwrap();
    assert_eq!(sys.len(), 1);
    assert_eq!(sys[0].group, "a");
    assert_eq!(f.texts("zzsy"), ["符号"], "不出两条");
}

/// 先到的组关着：同款条目归启用的组，照样出。
#[test]
fn duplicate_entry_prefers_enabled_group() {
    let f = fixture("dup_off", |d| {
        write(&d.join("phrases/a.phrases.toml"), SYM);
        write(&d.join("phrases/b.phrases.toml"), SYM);
    });
    f.store().set_phrase_group_enabled("a", false).unwrap();
    f.changed();
    assert_eq!(f.texts("zzsy"), ["符号"]);
    assert_eq!(f.store().list_system_phrases().unwrap()[0].group, "b");
}

/// 恢复默认：单条开关回到文件值，权重刷回文件值。
#[test]
fn restore_defaults_resets_entries() {
    let f = fixture("restore", two_builtin);
    let st = f.store();
    st.set_phrase_enabled("zzdt", "日期一", false).unwrap();
    st.update_phrase("zzsy", "符号", None, None, None, Some(9))
        .unwrap();
    WebDataHost::rebuild_phrases(&*f.c);
    assert!(f.texts("zzdt").is_empty());
    assert!(WebDataHost::restore_system_phrases(&*f.c) > 0);
    assert_eq!(f.texts("zzdt"), ["日期一"]);
    assert_eq!(weight_of(&f, "zzsy"), 1000);
}

/// 组文件改坏了：沿用上次的条目，也不同步（否则那组的修改行会被当成「已删」清掉）。
#[test]
fn broken_group_file_keeps_last_entries_and_edits() {
    let f = fixture("broken", two_builtin);
    let st = f.store();
    st.update_phrase("zzsy", "符号", None, None, None, Some(77))
        .unwrap();
    write(
        &f.dir.join("data/phrases/symbols.phrases.toml"),
        "[[phrases]\n",
    );
    WebDataHost::restore_missing_system_phrases(&*f.c, "测试");
    assert_eq!(f.texts("zzsy"), ["符号"]);
    assert_eq!(weight_of(&f, "zzsy"), 77);
}

#[test]
fn deleting_user_group_removes_its_entries() {
    let f = fixture("delete", two_builtin);
    f.store()
        .import_phrase_group("t", "", USER, None, true)
        .unwrap();
    f.changed();
    assert_eq!(f.texts("zzus"), ["用户组"]);
    f.store().delete_phrase_group("t").unwrap();
    f.changed();
    assert!(f.texts("zzus").is_empty());
}

#[test]
fn full_reload_reports_external_group_edit() {
    let f = fixture("reload", two_builtin);
    let st = f.store();
    st.import_phrase_group("t", "", USER, None, true).unwrap();
    f.changed();
    let r = reload_dict_files(&*f.c, None).unwrap();
    assert!(!r.contains(&PHRASE_GROUPS_CHANGED.to_string()), "{r:?}");

    let p = wind_store::phrase_groups::source_path(st.user_text_dir(), "t");
    let mut text = std::fs::read_to_string(&p).unwrap();
    text.push_str("\n[[phrases]]\ncode = \"zzus\"\ntext = \"外部加\"\n");
    std::fs::write(&p, text).unwrap();
    let r = reload_dict_files(&*f.c, None).unwrap();
    assert!(r.contains(&PHRASE_GROUPS_CHANGED.to_string()), "{r:?}");
    assert!(f.texts("zzus").contains(&"外部加".to_string()));
}

/// 候选「删除」写的是一条禁用的修改行：组内条目被它屏蔽，再启用只出一条。
#[test]
fn entry_disable_hides_group_entry() {
    let f = fixture("entry", two_builtin);
    let st = f.store();
    st.set_phrase_enabled("zzsy", "符号", false).unwrap();
    WebDataHost::rebuild_phrases(&*f.c);
    assert!(f.texts("zzsy").is_empty());
    st.set_phrase_enabled("zzsy", "符号", true).unwrap();
    WebDataHost::rebuild_phrases(&*f.c);
    assert_eq!(f.texts("zzsy"), ["符号"]);
}

/// 用户短语分库：条目当用户短语进短语层；整库关、条目停用、按方案关闭都生效；
/// 手改分库文件后全量重载能发现；分库不出现在系统短语组里。
#[test]
fn user_phrase_libs_reach_phrase_layer() {
    let f = fixture("libs", |_| {});
    let st = f.store();
    st.create_phrase_lib("工作").unwrap();
    st.add_phrase_lib_entry("工作", "zzlib", "分库短语", 0, 1800)
        .unwrap();
    st.add_phrase_lib_entry("工作", "zzlib", "停用的", 0, 1700)
        .unwrap();
    st.set_phrase_lib_entries_enabled("工作", &[("zzlib".into(), "停用的".into())], false)
        .unwrap();
    f.changed();
    assert_eq!(f.texts("zzlib"), ["分库短语"], "启用的条目进层，停用的不进");

    // 整库关
    st.set_phrase_lib_enabled("工作", false).unwrap();
    f.changed();
    assert!(!f.c.debug_phrase_owns_code("zzlib"));
    st.set_phrase_lib_enabled("工作", true).unwrap();
    f.changed();
    assert!(f.c.debug_phrase_owns_code("zzlib"));

    // 按方案关闭
    let active = f.c.engine_mgr().active_schema_id();
    st.set_phrase_lib_scope("工作", vec![active]).unwrap();
    f.changed();
    assert!(!f.c.debug_phrase_owns_code("zzlib"));
    st.set_phrase_lib_scope("工作", vec!["no-such-schema".into()])
        .unwrap();
    f.changed();
    assert!(f.c.debug_phrase_owns_code("zzlib"));

    // 手改文件（追加一行）→ 全量重载发现
    let p = st.user_text_dir().join("phrases/工作.phrases.dict.yaml");
    let mut body = std::fs::read_to_string(&p).unwrap();
    body.push_str("zzhand\t手写\t1500\t0\t1\n");
    std::fs::write(&p, body).unwrap();
    reload_dict_files(&*f.c, None).unwrap();
    assert_eq!(f.texts("zzhand"), ["手写"]);

    // 删分库：条目随之消失
    st.delete_phrase_lib("工作").unwrap();
    f.changed();
    assert!(!f.c.debug_phrase_owns_code("zzlib"));
}

/// 主用户短语是「默认」库：同样有整体开关与按方案关闭。
#[test]
fn default_user_phrases_follow_the_default_lib_switch() {
    let f = fixture("libdefault", |_| {});
    let st = f.store();
    st.add_phrase("zzdef", "默认短语", 0, 1800).unwrap();
    f.changed();
    assert_eq!(f.texts("zzdef"), ["默认短语"]);

    st.set_phrase_lib_enabled("", false).unwrap();
    f.changed();
    assert!(!f.c.debug_phrase_owns_code("zzdef"), "默认库关闭后不出");
    st.set_phrase_lib_enabled("", true).unwrap();
    f.changed();
    assert!(f.c.debug_phrase_owns_code("zzdef"));

    let active = f.c.engine_mgr().active_schema_id();
    st.set_phrase_lib_scope("", vec![active]).unwrap();
    f.changed();
    assert!(!f.c.debug_phrase_owns_code("zzdef"), "按方案关闭");
    assert!(!st.phrase_default_scope().1.is_empty());
}
