//! 分步选字后 Esc 取消：已转换前缀从未上屏，词频与上屏历史须回滚；整串选完照常学习。

use std::sync::Arc;

use wind_candidate::{Candidate, CandidateSource};
use wind_config::Config;
use wind_store::Store;

use crate::coordinator::Coordinator;

fn coord(tag: &str) -> (Arc<Coordinator>, Arc<Store>) {
    use std::io::Write;
    let base_dir = std::env::temp_dir().join(format!("wind_esc_undo_{tag}"));
    let schemas = base_dir.join("schemas");
    let _ = std::fs::remove_dir_all(&base_dir);
    std::fs::create_dir_all(&schemas).unwrap();
    let mut f = std::fs::File::create(schemas.join("py_test.schema.toml")).unwrap();
    write!(
        f,
        "[schema]\nid = \"py_test\"\n[engine]\ntype = \"pinyin\"\n"
    )
    .unwrap();
    let mut cfg = Config::default();
    cfg.schema.active = "py_test".into();
    cfg.schema.available = vec!["py_test".into()];
    cfg.schema.pinyin.frequency.enabled = true;
    let db = std::env::temp_dir().join(format!("wind_esc_undo_{tag}.redb"));
    let _ = std::fs::remove_file(&db);
    let store = Arc::new(Store::open(&db).unwrap());
    let c = Coordinator::new_headless_with_store(cfg, Some(base_dir.as_path()), Arc::clone(&store));
    (c, store)
}

fn cand(text: &str, code: &str, consumed: usize) -> Candidate {
    Candidate {
        text: text.into(),
        code: code.into(),
        source: CandidateSource::Pinyin,
        consumed_length: consumed,
        ..Default::default()
    }
}

fn count(store: &Store, code: &str, text: &str) -> u32 {
    store
        .get_freq("pinyin", code, text)
        .unwrap()
        .map_or(0, |r| r.count)
}

fn type_buffer(c: &Coordinator, buf: &str) {
    let mut st = c.state.lock().unwrap();
    st.input_buffer = buf.into();
    st.input_cursor_pos = buf.len();
}

#[test]
fn esc_after_partial_pick_undoes_freq_and_history() {
    let (c, store) = coord("partial");
    type_buffer(&c, "nihao");
    let mut st = c.state.lock().unwrap();
    c.commit_selected(&mut st, &cand("你", "ni", 2), 0);
    assert_eq!(count(&store, "ni", "你"), 1, "前提：选字当下已记");
    assert_eq!(c.recent_commits_snapshot(), vec!["你"]);
    c.cancel_session(&mut st);
    drop(st);
    assert_eq!(count(&store, "ni", "你"), 0, "取消后不应保留");
    assert!(c.recent_commits_snapshot().is_empty(), "上屏历史也回滚");
}

#[test]
fn esc_restores_previous_count_not_zero() {
    let (c, store) = coord("prev");
    store.record_freq("pinyin", "ni", "你").unwrap();
    store.record_freq("pinyin", "ni", "你").unwrap();
    type_buffer(&c, "nihao");
    let mut st = c.state.lock().unwrap();
    c.commit_selected(&mut st, &cand("你", "ni", 2), 0);
    assert_eq!(count(&store, "ni", "你"), 3);
    c.cancel_session(&mut st);
    drop(st);
    assert_eq!(count(&store, "ni", "你"), 2, "回到选字前的次数");
}

#[test]
fn esc_undoes_every_partial_segment() {
    let (c, store) = coord("two");
    type_buffer(&c, "nihaoma");
    let mut st = c.state.lock().unwrap();
    c.commit_selected(&mut st, &cand("你", "ni", 2), 0);
    c.commit_selected(&mut st, &cand("好", "hao", 3), 0);
    c.cancel_session(&mut st);
    drop(st);
    assert_eq!(count(&store, "ni", "你"), 0);
    assert_eq!(count(&store, "hao", "好"), 0);
}

#[test]
fn full_pick_still_learns() {
    let (c, store) = coord("full");
    type_buffer(&c, "ni");
    let mut st = c.state.lock().unwrap();
    c.commit_selected(&mut st, &cand("你", "ni", 2), 0);
    c.cancel_session(&mut st);
    drop(st);
    assert_eq!(
        count(&store, "ni", "你"),
        1,
        "整串上屏照常学习，之后 Esc 不影响"
    );
}

#[test]
fn partial_then_finish_still_learns_all_segments() {
    let (c, store) = coord("finish");
    type_buffer(&c, "nihao");
    let mut st = c.state.lock().unwrap();
    c.commit_selected(&mut st, &cand("你", "ni", 2), 0);
    c.commit_selected(&mut st, &cand("好", "hao", 3), 0);
    assert!(st.committed_segs.is_empty() && st.pending_freq_undo.is_empty());
    c.cancel_session(&mut st);
    drop(st);
    assert_eq!(count(&store, "ni", "你"), 1, "最终上屏后，前段学习保留");
    assert_eq!(count(&store, "hao", "好"), 1);
}
