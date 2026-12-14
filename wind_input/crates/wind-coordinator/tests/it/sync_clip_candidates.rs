//! 同步来的剪贴板作为候选（出厂 `cojt`，设计 docs/design/sync-clipboard.md §6）。
//!
//! 用仓库 `data/system.phrases.toml` 里的出厂词条（不是 `build_dev/data`，理由同
//! `builtin_reverse_phrase.rs`），自带临时码表方案，不依赖词库数据。

use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use wind_bridge::handler::{KeyAction, KeyEventData, MessageHandler};
use wind_config::Config;
use wind_coordinator::Coordinator;
use wind_coordinator::clip_history::{ClipEntry, ClipImage};
use wind_coordinator::host_services::HostServices;
use wind_ipc::protocol::EVENT_KEY_DOWN;

/// 记下写系统剪贴板的次数：收到的内容只进候选，写剪贴板是同步进程按 `clip.auto_write` 做的事。
struct CountingClipboard(Arc<AtomicUsize>);

impl HostServices for CountingClipboard {
    fn clipboard_set_text(&self, _text: &str) -> anyhow::Result<()> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

struct Fixture {
    coord: Arc<Coordinator>,
    writes: Arc<AtomicUsize>,
    dir: PathBuf,
    ov: PathBuf,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
        let _ = std::fs::remove_dir_all(&self.ov);
    }
}

fn factory_cojt() -> Vec<wind_phrase::PhraseSeed> {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../data/phrases");
    let mut files: Vec<PathBuf> = std::fs::read_dir(&dir)
        .unwrap_or_else(|e| panic!("找不到出厂短语目录 {}：{e}", dir.display()))
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.to_string_lossy().ends_with(".phrases.toml"))
        .collect();
    files.sort();
    let seeds: Vec<_> = files
        .iter()
        .flat_map(|p| wind_phrase::PhraseLayer::parse_system_entries_for(p, "windows"))
        .filter(|e| e.code == "cojt")
        .map(|e| wind_phrase::PhraseSeed {
            code: e.code,
            text: e.text,
            weight: e.weight,
            position: e.position,
            is_system: true,
            category: e.category,
            group: String::new(),
        })
        .collect();
    assert!(seeds.len() >= 2, "出厂 cojt 至少要能列出两条");
    seeds
}

fn fixture(tag: &str) -> Fixture {
    let dir = std::env::temp_dir().join(format!("wind_sync_clip_{tag}"));
    let _ = std::fs::remove_dir_all(&dir);
    let schemas = dir.join("schemas");
    std::fs::create_dir_all(schemas.join("st")).unwrap();
    std::fs::write(
        schemas.join("st.schema.toml"),
        "[schema]\nid = \"st\"\nname = \"同步剪贴板测试\"\n\
         [engine]\ntype = \"codetable\"\n\
         [engine.codetable]\nmax_code_length = 4\n\
         [[dictionaries]]\nid = \"main\"\npath = \"st/st.dict.yaml\"\ndefault = true\n",
    )
    .unwrap();
    std::fs::write(
        schemas.join("st/st.dict.yaml"),
        "---\nname: st\nversion: \"1\"\n...\n阿\ta\n",
    )
    .unwrap();
    let mut c = Config::default();
    c.schema.available = vec!["st".into()];
    c.schema.active = "st".into();
    c.input.default.chinese_mode = true;
    let ov = std::env::temp_dir().join(format!("wind_sync_clip_ov_{tag}"));
    let _ = std::fs::remove_dir_all(&ov);
    std::fs::create_dir_all(&ov).unwrap();
    let coord = Coordinator::new_headless_with_override(c, Some(&dir), Some(ov.clone()));
    let writes = Arc::new(AtomicUsize::new(0));
    coord.set_host_services(Arc::new(CountingClipboard(writes.clone())));
    coord.debug_install_phrases(factory_cojt());
    Fixture {
        coord,
        writes,
        dir,
        ov,
    }
}

fn press(coord: &Coordinator, vk: u32) -> KeyAction {
    coord.handle_key_event(&KeyEventData {
        key_code: vk,
        scan_code: 0,
        modifiers: 0,
        event_type: EVENT_KEY_DOWN,
        toggles: 0,
        event_seq: 0,
        prev_char: 0,
        seq_char: 0,
    })
}

fn type_keys(coord: &Coordinator, s: &str) {
    for ch in s.chars() {
        press(coord, ch.to_ascii_uppercase() as u32);
    }
}

fn receive(coord: &Coordinator, id: &str, text: &str) {
    assert!(coord.push_received_clip(ClipEntry {
        id: id.into(),
        text: text.into(),
        from_name: Some("手机".into()),
        ts: 0,
        image: None,
    }));
}

fn receive_image(coord: &Coordinator, id: &str, size: u32) {
    assert!(coord.push_received_clip(ClipEntry {
        id: id.into(),
        text: String::new(),
        from_name: Some("书房".into()),
        ts: 0,
        image: Some(ClipImage {
            from_dev: "pc-a".into(),
            size,
        }),
    }));
}

/// 等取图请求到达（命令在独立线程执行）；再多等一会儿，确认没有多发。
fn settled_fetches(got: &Mutex<Vec<String>>, want: usize) -> Vec<String> {
    let t = std::time::Instant::now();
    while got.lock().unwrap().len() < want {
        assert!(
            t.elapsed() < std::time::Duration::from_secs(5),
            "等不到取图请求"
        );
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    std::thread::sleep(std::time::Duration::from_millis(200));
    got.lock().unwrap().clone()
}

/// 记下请求取图的 id。
fn watch_fetches(coord: &Coordinator) -> Arc<Mutex<Vec<String>>> {
    let got = Arc::new(Mutex::new(Vec::new()));
    let g = got.clone();
    coord.set_clip_image_fetch(Box::new(move |id: &str| {
        g.lock().unwrap().push(id.to_string());
    }));
    got
}

/// 收到的图片在 `cojt` 里列出「[图片] 来自 设备（大小）」；选中不上屏任何文字、不碰剪贴板写入，
/// 只发一次取图请求（带的是选中的那条的 id）。文字条目照旧上屏。
#[test]
fn received_image_is_listed_and_picking_it_fetches_without_text() {
    let f = fixture("image");
    let fetched = watch_fetches(&f.coord);
    receive(&f.coord, "a", "文字");
    receive_image(&f.coord, "img-1", 1_572_864);
    type_keys(&f.coord, "cojt");
    assert_eq!(
        f.coord.debug_all_candidate_texts(),
        ["[图片] 来自 书房（1.5 MB）", "来自 手机：文字"]
    );
    assert!(fetched.lock().unwrap().is_empty(), "显示候选不取图");
    let act = press(&f.coord, 0x31);
    assert!(
        !matches!(act, KeyAction::InsertText { .. }),
        "选图片不上屏文字：{act:?}"
    );
    assert_eq!(settled_fetches(&fetched, 1), ["img-1"], "只取一次");
    assert_eq!(f.writes.load(Ordering::SeqCst), 0);
    esc(&f.coord);
    type_keys(&f.coord, "cojt");
    assert_eq!(pick(&f.coord, 1), "文字");
    assert_eq!(settled_fetches(&fetched, 1).len(), 1);
}

/// 显示后又到一张图：选中的仍是看到的那张。
#[test]
fn image_arriving_while_shown_does_not_shift_the_fetch() {
    let f = fixture("image_race");
    let fetched = watch_fetches(&f.coord);
    receive_image(&f.coord, "img-1", 100);
    type_keys(&f.coord, "cojt");
    receive_image(&f.coord, "img-2", 200);
    press(&f.coord, 0x31);
    assert_eq!(settled_fetches(&fetched, 1), ["img-1"]);
}

/// 选中第 `idx` 项（0 起），返回上屏文本。
fn pick(coord: &Coordinator, idx: usize) -> String {
    match press(coord, 0x31 + idx as u32) {
        KeyAction::InsertText { text, .. } => text,
        other => panic!("应上屏，实际 {other:?}"),
    }
}

/// 账号、密码连发：两条都成候选、新的在前，选中上屏全文，从不碰系统剪贴板。
#[test]
fn received_clip_becomes_candidate_without_touching_system_clipboard() {
    let f = fixture("basic");
    receive(&f.coord, "a", "user@example.com");
    receive(&f.coord, "b", "p@ss\nword");
    type_keys(&f.coord, "cojt");
    let got = f.coord.debug_all_candidate_texts();
    assert_eq!(
        got,
        ["来自 手机：p@ss…", "来自 手机：user@example.com"],
        "两条按到达顺序都在、新的在前，不合并"
    );
    assert_eq!(pick(&f.coord, 1), "user@example.com");
    type_keys(&f.coord, "cojt");
    assert_eq!(
        pick(&f.coord, 0),
        "p@ss\nword",
        "多行文本上屏全文，预览只管显示"
    );
    assert_eq!(f.writes.load(Ordering::SeqCst), 0, "不写系统剪贴板");
}

/// 候选已显示后又到一条：选中的仍是看到的那条，而不是挤到同一位次的新条目。
#[test]
fn item_arriving_while_shown_does_not_shift_the_pick() {
    let f = fixture("race");
    receive(&f.coord, "a", "账号");
    receive(&f.coord, "b", "密码");
    type_keys(&f.coord, "cojt");
    assert_eq!(
        f.coord.debug_all_candidate_texts(),
        ["来自 手机：密码", "来自 手机：账号"]
    );
    receive(&f.coord, "c", "迟到的");
    assert_eq!(pick(&f.coord, 0), "密码");
}

/// 还没收到任何内容（含剪贴板同步没开）：只出一条命令名提示，写明要开开关；选中什么都不上屏。
#[test]
fn nothing_received_shows_hint_only() {
    let f = fixture("empty");
    type_keys(&f.coord, "cojt");
    assert_eq!(
        f.coord.debug_all_candidate_texts(),
        ["同步来的剪贴板（暂无，需开启「同步剪贴板」）"]
    );
    assert!(
        !matches!(press(&f.coord, 0x31), KeyAction::InsertText { .. }),
        "提示不上屏"
    );
}

/// 开关开着、只是还没收到：提示「暂无同步内容」，不再说要开开关；关掉后恢复原提示。
#[test]
fn nothing_received_while_enabled_says_empty() {
    let f = fixture("empty_on");
    f.coord.set_sync_clip_enabled(true);
    type_keys(&f.coord, "cojt");
    assert_eq!(
        f.coord.debug_all_candidate_texts(),
        ["同步来的剪贴板（暂无同步内容）"]
    );
    esc(&f.coord);
    f.coord.set_sync_clip_enabled(false);
    type_keys(&f.coord, "cojt");
    assert_eq!(
        f.coord.debug_all_candidate_texts(),
        ["同步来的剪贴板（暂无，需开启「同步剪贴板」）"]
    );
}

fn esc(coord: &Coordinator) {
    press(coord, 0x1B);
}

/// 显示过之后又收到新条目：前缀列举与不经显示的执行都不会上屏旧条目。
#[test]
fn stale_display_never_commits_old_item_via_prefix_or_hotkey() {
    let f = fixture("stale");
    receive(&f.coord, "a", "旧一");
    type_keys(&f.coord, "cojt");
    esc(&f.coord);
    receive(&f.coord, "b", "新二");
    receive(&f.coord, "c", "新三");
    type_keys(&f.coord, "coj");
    let nav = f.coord.debug_all_candidate_texts();
    assert!(
        !nav.iter()
            .any(|t| t.contains("剪贴板") || t.contains("来自")),
        "cojt 不进前缀列举：{nav:?}"
    );
    esc(&f.coord);
    // 热键 / 菜单执行同一个动作：按当前位次取最新
    assert_eq!(
        f.coord
            .debug_eval_cc_text(r#"$CC("x", type(sync.clip(1)))"#)
            .as_deref(),
        Some("新三")
    );
}

/// 剪贴板同步关掉：已收到的内存历史一并清掉。
#[test]
fn clearing_history_removes_candidates() {
    let f = fixture("clear");
    receive(&f.coord, "a", "账号");
    f.coord.clear_received_clips();
    type_keys(&f.coord, "cojt");
    assert_eq!(
        f.coord.debug_all_candidate_texts(),
        ["同步来的剪贴板（暂无，需开启「同步剪贴板」）"]
    );
}
