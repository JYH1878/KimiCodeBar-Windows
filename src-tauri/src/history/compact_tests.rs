use super::*;
use std::fs;

#[test]
fn compact_history_retains_old_points_order_zero_and_rename_recovery() {
    let _guard = crate::TEST_ENV_LOCK.lock().unwrap();
    let root = std::env::temp_dir().join(format!("kcb-history-{}", uuid::Uuid::new_v4()));
    let previous = std::env::var_os("KIMICODEBAR_CONFIG_DIR");
    fs::create_dir(&root).unwrap();
    std::env::set_var("KIMICODEBAR_CONFIG_DIR", &root);
    let path = history_file_path("demo");
    let tmp = root.join("history-demo.json.tmp");
    let mut store = HistoryStore::new();
    for i in 0..MAX_POINTS {
        let t = 1_800_000_000 + i as i64;
        store.append_at(
            HistoryPoint {
                t,
                weekly: (i % 3 == 0).then_some(0.0),
                monthly: Some(66.25),
                five_hour: (i % 4 == 0).then_some(43.75),
            },
            t,
        );
    }
    let old = serde_json::to_vec_pretty(&store).unwrap();
    let compact = serde_json::to_vec(&store).unwrap();
    fs::write(&path, &old).unwrap();
    let loaded = HistoryStore::load("demo");
    assert_eq!(loaded.points(), store.points());
    loaded.save("demo").unwrap();
    let bytes = fs::read(&path).unwrap();
    let legacy: HistoryStore = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(legacy.points(), store.points());
    assert!(!tmp.exists());
    fs::create_dir(&tmp).unwrap();
    assert!(HistoryStore::new().save("demo").is_err());
    assert_eq!(fs::read(&path).unwrap(), bytes);
    fs::remove_dir_all(&root).unwrap();
    match previous {
        Some(value) => std::env::set_var("KIMICODEBAR_CONFIG_DIR", value),
        None => std::env::remove_var("KIMICODEBAR_CONFIG_DIR"),
    }
    assert_eq!(bytes.len(), compact.len());
    assert!(bytes.len() < old.len());
}
