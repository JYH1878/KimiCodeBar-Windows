use super::*;
use std::fs;

#[test]
fn compact_checkpoint_roundtrips_with_old_reader_and_preserves_last_good_on_failure() {
    let dir = std::env::temp_dir().join(format!("kcb-state-{}", uuid::Uuid::new_v4()));
    let path = dir.join("scan-state.json");
    let mut state = fresh_state();
    state.history_generation = 12;
    state.first_scan_at = Some(50);
    state.last_scan_at = Some(111);
    for i in 1..=512 {
        let key = format!(r"D:\目录 {i}\wire.jsonl");
        state.files.insert(
            key.clone(),
            FileCursor {
                offset: 6000 + i,
                ident: FileIdent {
                    index: Some(i),
                    volume: Some(2),
                    head: Some(i + 4),
                    head_len: Some(4096),
                },
                anchor: u64::MAX - i,
                prefix_hash: 5 + i,
                kind: LogKind::Kimi,
            },
        );
        state.origins.insert(key.clone(), "目录".to_owned());
        state.kimi_models.insert(key, "model".to_owned());
    }
    let expected = serde_json::to_value(&state).unwrap();
    let pretty = serde_json::to_vec_pretty(&state).unwrap();
    fs::create_dir(&dir).unwrap();
    fs::write(&path, &pretty).unwrap();
    let old = read_state(&path).unwrap();
    assert_eq!(serde_json::to_value(&old).unwrap(), expected);
    // Preserve the legacy header, then require every remaining byte to
    // match serde_json's compact encoding with the decoded map order.
    let compact = serde_json::to_string(&old)
        .unwrap()
        .replacen("\"version\":", "\"version\": ", 1);
    save_state(&path, &old).unwrap();
    let actual = fs::read(&path).unwrap();
    assert!(actual.starts_with(format!("{{\"version\": {STATE_VERSION},").as_bytes()));
    assert_eq!(actual, compact.as_bytes());
    let legacy: ScanState =
        serde_json::from_value(serde_json::from_slice(&actual).unwrap()).unwrap();
    assert_eq!(serde_json::to_value(legacy).unwrap(), expected);
    fs::create_dir(dir.join("scan-state.json.tmp")).unwrap();
    assert!(save_state(&path, &fresh_state()).is_err());
    assert_eq!(fs::read(&path).unwrap(), actual);
    fs::remove_dir_all(dir).unwrap();
    assert!(compact.len() < pretty.len());
    assert_eq!(actual.len(), compact.len());
}

#[test]
fn same_size_same_timestamp_replacement_and_truncation_cannot_reuse_stale_state() {
    let dir = std::env::temp_dir().join(format!("kcb-state-{}", uuid::Uuid::new_v4()));
    let path = dir.join("scan-state.json");
    let mut prior = fresh_state();
    prior.history_generation = 123;
    prior.files.insert("one".into(), FileCursor::legacy(456));
    save_state(&path, &prior).unwrap();
    let stamp = fs::metadata(&path).unwrap();
    assert_eq!(load_state(&path).history_generation, 123);
    prior.history_generation = 124;
    prior.files.insert("one".into(), FileCursor::legacy(333));
    save_state(&path, &prior).unwrap();
    fs::OpenOptions::new()
        .write(true)
        .open(&path)
        .unwrap()
        .set_modified(stamp.modified().unwrap())
        .unwrap();
    assert_eq!(stamp.len(), fs::metadata(&path).unwrap().len());
    let next = read_state(&path).unwrap();
    assert_eq!(next.history_generation, 124);
    assert_eq!(next.files["one"].offset, 333);
    fs::write(&path, b"{").unwrap();
    assert!(read_state(&path).is_none());
    fs::remove_dir_all(dir).unwrap();
}
