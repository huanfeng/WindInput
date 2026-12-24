use super::*;
use wind_bridge::handler::{FocusData, MessageHandler};

const EDIT_FIRST: &str = "[[apps]]\nprocess = \"edit.exe\"\ninitial_mode = \"chinese\"\n\
                          initial_punct = \"english\"\ninitial_timing = \"first_entry\"\n";

fn coord(tag: &str, compat: &str, f: impl FnOnce(&mut Config)) -> Arc<Coordinator> {
    let dir = std::env::temp_dir().join(format!("wind_entry_{tag}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("compat.toml"), compat).unwrap();
    let mut cfg = Config::default();
    f(&mut cfg);
    // 不带持久化：开着「记住上次状态」的用例否则会把切换写进本机真实的状态目录，下次再读回来。
    let c = Coordinator::new_headless_with_ui(cfg, None).0;
    *c.app_compat.lock().unwrap() = wind_config::app_compat::AppCompat::load(None, Some(&dir));
    let _ = std::fs::remove_dir_all(&dir);
    c
}

fn focus_win(c: &Coordinator, pid: u32, name: &str, class: &str) {
    let t = ((pid as u64) << 32) | 1;
    let sync = c.get_current_mode(t, class, "", name);
    c.handle_focus_gained(&FocusData {
        x: 1,
        y: 1,
        height: 20,
        composition_start_x: 0,
        composition_start_y: 0,
        client_token: t,
        input_scope_mask: 0,
        disabled: false,
        reason: 2,
        caret_source: 0,
        bundle_id: name.into(),
        window_class: class.into(),
        window_title: String::new(),
    });
    let now = st(c);
    assert_eq!((sync.0, sync.2), now, "同步段回传须与重型段落定的状态一致");
}

fn focus(c: &Coordinator, pid: u32, name: &str) {
    focus_win(c, pid, name, "");
}

/// (中文模式, 中文标点)
fn st(c: &Coordinator) -> (bool, bool) {
    let s = c.state.lock().unwrap();
    (s.chinese_mode, s.chinese_punct)
}

/// 跑遍影响初始状态的三个全局开关。
fn each_config(tag: &str, compat: &str, f: impl Fn(&Arc<Coordinator>, &str)) {
    for follow in [false, true] {
        for remember in [false, true] {
            for scope in ["global", "app"] {
                let id = format!("{tag}_{follow}_{remember}_{scope}");
                let c = coord(&id, compat, |cfg| {
                    cfg.input.punct.follow_mode = follow;
                    cfg.input.default.remember_last_state = remember;
                    cfg.input.default.state_scope = scope.into();
                });
                f(&c, &id);
            }
        }
    }
}

#[test]
fn first_entry_keeps_manual_state_until_the_process_restarts() {
    each_config("first", EDIT_FIRST, |c, id| {
        focus(c, 1, "browser.exe");
        focus(c, 2, "edit.exe");
        assert_eq!(st(c), (true, false), "{id}：首次切入按规则");
        c.dispatch_hotkey("toggle_punct");
        assert_eq!(st(c), (true, true));
        focus(c, 1, "browser.exe");
        focus(c, 2, "edit.exe");
        assert_eq!(st(c), (true, true), "{id}：切回来沿用手切的标点");
        c.dispatch_hotkey("toggle_mode");
        let left = st(c);
        assert!(!left.0);
        focus(c, 1, "browser.exe");
        focus(c, 2, "edit.exe");
        assert_eq!(st(c), left, "{id}：中英文同样沿用");
        // 软件关掉重开：新进程按规则重新开始。
        focus(c, 1, "browser.exe");
        focus(c, 3, "edit.exe");
        assert_eq!(st(c), (true, false), "{id}：重启后规则重新生效");
    });
}

#[test]
fn every_entry_is_the_default_and_reapplies_each_time() {
    for timing in ["", "initial_timing = \"every_entry\"\n"] {
        let compat = format!(
            "[[apps]]\nprocess = \"edit.exe\"\ninitial_mode = \"chinese\"\ninitial_punct = \"english\"\n{timing}"
        );
        let c = coord(&format!("every{}", timing.len()), &compat, |_| {});
        focus(&c, 2, "edit.exe");
        c.dispatch_hotkey("toggle_punct");
        focus(&c, 1, "browser.exe");
        focus(&c, 2, "edit.exe");
        assert_eq!(st(&c), (true, false));
    }
}

/// 规则设的标点不能留给下一个应用：浏览器原本是中文标点，去规则应用转一圈回来仍是。
#[test]
fn punct_rule_does_not_leak_into_the_next_app() {
    each_config("leak", EDIT_FIRST, |c, id| {
        focus(c, 1, "browser.exe");
        let before = st(c);
        assert_eq!(before, (true, true));
        focus(c, 2, "edit.exe");
        focus(c, 1, "browser.exe");
        assert_eq!(st(c), before, "{id}");
    });
}

/// 还原的是进来之前那个值，不是配置默认：用户在浏览器里手切成英文标点，转一圈回来仍是英文。
#[test]
fn leaving_restores_the_punct_from_before_entering() {
    let compat = "[[apps]]\nprocess = \"edit.exe\"\ninitial_punct = \"chinese\"\n\
                  [[apps]]\nprocess = \"note.exe\"\ninitial_punct = \"chinese\"\n";
    let c = coord("before", compat, |_| {});
    focus(&c, 1, "browser.exe");
    c.dispatch_hotkey("toggle_punct");
    assert_eq!(st(&c), (true, false));
    focus(&c, 2, "edit.exe");
    assert_eq!(st(&c), (true, true));
    focus(&c, 3, "note.exe");
    focus(&c, 1, "browser.exe");
    assert_eq!(
        st(&c),
        (true, false),
        "连过两个标点规则应用也还原到最初那个值"
    );
}

/// 只写了标点的规则不该连中英文一起记住。
#[test]
fn only_the_items_the_rule_sets_are_remembered() {
    let compat = "[[apps]]\nprocess = \"edit.exe\"\ninitial_punct = \"english\"\n\
                  initial_timing = \"first_entry\"\n";
    let c = coord("partial", compat, |_| {});
    focus(&c, 2, "edit.exe");
    c.dispatch_hotkey("toggle_mode");
    assert!(!st(&c).0);
    focus(&c, 1, "browser.exe");
    let elsewhere = st(&c).0;
    focus(&c, 2, "edit.exe");
    assert_eq!(st(&c).0, elsewhere, "中英文仍走全局逻辑");
}

/// 同一进程两个窗口各有规则：各记各的。
#[test]
fn window_rules_remember_separately() {
    let compat = "[[apps]]\nprocess = \"app.exe\"\nclass = \"Edit\"\ninitial_mode = \"chinese\"\n\
                  initial_timing = \"first_entry\"\n\
                  [[apps]]\nprocess = \"app.exe\"\nclass = \"Term\"\ninitial_mode = \"english\"\n\
                  initial_timing = \"first_entry\"\n";
    let c = coord("windows", compat, |_| {});
    focus_win(&c, 5, "app.exe", "Edit");
    assert!(st(&c).0);
    focus_win(&c, 5, "app.exe", "Term");
    assert!(!st(&c).0);
    c.dispatch_hotkey("toggle_mode");
    assert!(st(&c).0);
    focus_win(&c, 5, "app.exe", "Edit");
    c.dispatch_hotkey("toggle_mode");
    assert!(!st(&c).0);
    focus_win(&c, 5, "app.exe", "Term");
    assert!(st(&c).0, "Term 记住中文");
    focus_win(&c, 5, "app.exe", "Edit");
    assert!(!st(&c).0, "Edit 记住英文");
}

/// 切走再切回本输入法（激活重置）不算重新启动，记忆仍在。
#[test]
fn reactivating_the_ime_keeps_the_memory() {
    each_config("activate", EDIT_FIRST, |c, id| {
        focus(c, 2, "edit.exe");
        c.dispatch_hotkey("toggle_punct");
        let left = st(c);
        c.handle_ime_deactivated((2u64 << 32) | 1);
        c.handle_ime_activated((2u64 << 32) | 1);
        assert_eq!(st(c), left, "{id}");
    });
}

/// 改了规则值，下次切入按新规则套用，不沿用旧规则下的记忆。
#[test]
fn changing_the_rule_restarts_the_memory() {
    let c = coord("change", EDIT_FIRST, |_| {});
    focus(&c, 2, "edit.exe");
    focus(&c, 1, "browser.exe");
    let mut rule = c.resolve_compat("edit.exe", &FocusWindow::default());
    let r = Arc::make_mut(&mut rule).rule.as_mut().unwrap();
    r.initial_mode = Some(InitialMode::English);
    *c.app_compat.lock().unwrap() = wind_config::app_compat::AppCompat::from_rules(vec![r.clone()]);
    focus(&c, 2, "edit.exe");
    assert!(!st(&c).0);
}

#[test]
fn a_reused_pid_with_a_new_start_time_forgets_the_memory() {
    let rule = AppCompatRule {
        process: "edit.exe".into(),
        initial_mode: Some(InitialMode::Chinese),
        initial_timing: Some(InitialTiming::FirstEntry),
        ..Default::default()
    };
    let e = EntryState::default();
    e.note_process_start(7, Some(100));
    e.put(7, vec![], Some(&rule), (false, true));
    e.note_process_start(7, Some(100));
    e.note_process_start(7, None);
    assert!(e.get(7, &[], Some(&rule)).is_some(), "同一进程重连不清");
    e.note_process_start(7, Some(200));
    assert!(
        e.get(7, &[], Some(&rule)).is_none(),
        "同名软件重启拿到同一个 pid"
    );
}
