//! 通用词库真实数据冒烟（`#[ignore]`）：拿随包细胞库去掉拼音当通用词库，为五笔86与拼音派生，
//! 看耗时、出码失败与挂上后能否打出。
//! `cargo test --release -p wind-engine --test universal_eval -- --ignored --nocapture`；
//! `WIND_UNI_CELL=<细胞库名>` 换库（默认 sport）。

use std::path::PathBuf;
use std::sync::Arc;

use wind_config::Config;
use wind_engine::EngineManager;

#[test]
#[ignore]
fn universal_real_data_smoke() {
    let data = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../build_dev/data");
    let cell = std::env::var("WIND_UNI_CELL").unwrap_or_else(|_| "sport".into());
    let src =
        std::fs::read_to_string(data.join(format!("schemas/pinyin/ext/{cell}.dict.yaml"))).unwrap();
    let body = src.split("\n...\n").nth(1).unwrap_or("");
    let rows: Vec<(String, String)> = body
        .lines()
        .filter(|l| !l.starts_with('#'))
        .filter_map(|l| {
            let c: Vec<&str> = l.split('\t').collect();
            (c.len() >= 2 && c[0].chars().count() >= 2)
                .then(|| (c[0].to_string(), c[1].to_string()))
        })
        .collect();
    let tmp = std::env::temp_dir().join(format!("wi-uni-eval-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let store = Arc::new(wind_store::Store::open(tmp.join("u.redb")).unwrap());
    let ud = store.user_text_dir().join("universal");
    std::fs::create_dir_all(&ud).unwrap();
    let mut text = String::from("---\nname: 评测\nkind: universal\n...\n");
    for (w, _) in &rows {
        text.push_str(w);
        text.push('\n');
    }
    std::fs::write(ud.join("evalcell.dict.yaml"), text).unwrap();
    std::fs::write(
        ud.join("index.toml"),
        "[[dict]]\nid = \"evalcell\"\nenabled = true\n",
    )
    .unwrap();

    let mut cfg = Config::default();
    cfg.schema.available = vec!["wubi86".into(), "pinyin".into()];
    cfg.schema.active = "wubi86".into();
    let m = EngineManager::with_store_override(
        &cfg,
        Some(&data),
        Some(store.clone()),
        Some(tmp.join("ov")),
    );
    let _ = m.convert_with("wubi86", "a", 5);
    let _ = m.convert_with("pinyin", "a", 5);
    let t0 = std::time::Instant::now();
    let changed = m.refresh_universal();
    println!(
        "{cell}: {} 词，派生用时 {:?}，重建 {changed:?}",
        rows.len(),
        t0.elapsed()
    );
    for st in m.universal_status("evalcell") {
        println!(
            "  {} {} rows={} failed={} {:?}",
            st.data_schema, st.state, st.rows, st.failed, st.error
        );
    }
    let t1 = std::time::Instant::now();
    assert!(m.refresh_universal().is_empty(), "二次复核不重建");
    println!("二次复核 {:?}", t1.elapsed());

    // 拼音：全拼打出率
    let sample: Vec<&(String, String)> = rows.iter().step_by((rows.len() / 300).max(1)).collect();
    let (mut top1, mut top9) = (0, 0);
    for (w, code) in &sample {
        let t: Vec<String> = m
            .convert_with("pinyin", &code.replace(' ', ""), 9)
            .candidates
            .into_iter()
            .map(|c| c.text)
            .collect();
        top1 += (t.first() == Some(w)) as usize;
        top9 += t.contains(w) as usize;
    }
    println!("拼音 抽样 {}：首选 {top1} 前九 {top9}", sample.len());
    if let Some(r) = wind_engine::manager::universal::derived_root(store.user_text_dir()) {
        let _ = std::fs::remove_dir_all(r);
    }
    let _ = std::fs::remove_dir_all(&tmp);
}
