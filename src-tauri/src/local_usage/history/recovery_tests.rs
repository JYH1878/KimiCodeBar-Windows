use super::*;

#[test]
fn an_interrupted_writer_is_recovered_before_the_first_evidence_lookup() {
    let root = std::env::temp_dir().join(format!("kcb-recovery-{}", uuid::Uuid::new_v4()));
    let path = root.join("live.json");
    let copy = root.join("cut.json");
    let journal = |p: &Path| path_for(p).with_extension("sqlite-journal");

    // Stage uncommitted pages and a real rollback journal in a private
    // test ledger. No statements or other connections run during the copy.
    let db = open(&path).unwrap();
    db.execute_batch("PRAGMA journal_mode=DELETE; BEGIN IMMEDIATE; UPDATE generation SET value=7;")
        .unwrap();
    db.cache_flush().unwrap();
    std::fs::copy(path_for(&path), path_for(&copy)).unwrap();
    std::fs::copy(journal(&path), journal(&copy)).unwrap();
    db.execute_batch("ROLLBACK").unwrap();
    drop(db);

    assert_eq!(
        &std::fs::read(journal(&copy)).unwrap()[..8],
        &[0xd9, 0xd5, 5, 0xf9, 0x20, 0xa1, 0x63, 0xd7]
    );
    let mut state = super::super::state::fresh_state();
    let evidence = Evidence::open(&copy, &mut state);
    assert!(
        !evidence.failed.get(),
        "first scan could not recover the journal"
    );
    let generation: i64 = evidence
        .db
        .as_ref()
        .unwrap()
        .query_row("SELECT value FROM generation", [], |r| r.get(0))
        .unwrap();
    assert_eq!(generation, 0);
    assert!(!journal(&copy).exists());
    drop(evidence);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn scan_releases_its_read_snapshot_before_reusing_the_connection() {
    let root = std::env::temp_dir().join(format!("kcb-writer-{}", uuid::Uuid::new_v4()));
    let path = root.join("state.json");
    let mut state = super::super::state::fresh_state();
    let blank = Evidence::open(&path, &mut state);
    assert!(!path_for(&path).exists());
    let other = blank.writer(&path).unwrap();
    other.pragma_update(None, "journal_mode", "WAL").unwrap();
    let evidence = Evidence::open(&path, &mut state);
    let first = evidence.db.as_ref().unwrap();
    assert!(!first.is_autocommit());
    first.pragma_update(None, "cache_size", -1551).unwrap();
    other.execute("UPDATE generation SET value=9", []).unwrap();

    let generation = |db: &Connection| -> i64 {
        db.query_row("SELECT value FROM generation", [], |r| r.get(0))
            .unwrap()
    };
    assert_eq!(generation(first), 0);
    let writer = evidence.writer(&path).unwrap();
    assert!(writer.is_autocommit());
    assert_eq!(generation(&writer), 9);
    let setting = |key: &str| {
        writer
            .pragma_query_value(None, key, |r| r.get::<_, i64>(0))
            .unwrap()
    };
    assert_eq!(setting("cache_size"), -1551);
    assert_eq!(setting("secure_delete"), 1);
    drop(writer);

    let failed = Evidence::open(&path, &mut state);
    assert!(failed
        .read::<()>(|_| Err(rusqlite::Error::InvalidQuery))
        .is_none());
    assert!(failed.writer(&path).is_err());
    assert_eq!(generation(&other), 9);
    drop(other);
    std::fs::remove_dir_all(root).unwrap();
}
