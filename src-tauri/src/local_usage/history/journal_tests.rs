use super::*;
use chrono::{DateTime, Utc};

fn commit(
    path: &Path,
    state: &mut ScanState,
    at: &DateTime<Utc>,
    sources: &[super::super::LocalSourceHealth],
    tz: &Utc,
) -> rusqlite::Result<()> {
    super::commit(open(path)?, state, at, sources, tz)
}

fn rows(time: i64, who: &str) -> Vec<Change> {
    (0..128)
        .map(|i| {
            let mut history = Identity::new("kimi", &format!("call-{i}"), Some("session"));
            history.file_alias = Some(format!("alias-{i}"));
            Change::Put(
                who.into(),
                UsageEvent {
                    ts_ms: time,
                    model: "kimi-code/k3".into(),
                    tokens: 8,
                    cache_read: 0,
                    input_total: 8,
                    history,
                },
            )
        })
        .collect()
}

fn check(db: &Connection) -> (i64, i64, i64) {
    let ok: String = db
        .query_row("PRAGMA quick_check", [], |r| r.get(0))
        .unwrap();
    assert_eq!(ok, "ok");
    db.query_row(
        "SELECT count(*),coalesce(sum(tokens),0),(SELECT value FROM generation)
                  FROM usage WHERE account<>''",
        [],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )
    .unwrap()
}

#[test]
fn replay_updates_only_changed_rows_including_null_transitions_and_alias_matches() {
    let root = std::env::temp_dir().join(format!("kcb-replay-{}", uuid::Uuid::new_v4()));
    let path = root.join("scan-state.json");
    let at = DateTime::from_timestamp(1_797_314_400, 0).unwrap();
    let db = open(&path).unwrap();
    db.execute_batch(
        "CREATE TABLE changes(id TEXT);
         CREATE TRIGGER observe_updates AFTER UPDATE ON usage
         BEGIN INSERT INTO changes VALUES (NEW.id); END;",
    )
    .unwrap();
    let updated = || {
        db.prepare("SELECT id FROM changes ORDER BY id")
            .unwrap()
            .query_map([], |r| r.get::<_, String>(0))
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap()
    };
    let mut state = super::super::state::fresh_state();
    state.history_changes = rows(at.timestamp_millis(), "owner");
    commit(&path, &mut state, &at, &[], &Utc).unwrap();
    // A lost cursor causes an identical replay, now under another login.
    // A missing session must still use the existing attribution evidence.
    let mut stale = super::super::state::fresh_state();
    stale.history_changes = rows(at.timestamp_millis(), "other");
    for item in &mut stale.history_changes {
        let Change::Put(_, event) = item else {
            unreachable!()
        };
        event.history.session = None;
    }
    commit(&path, &mut stale, &at, &[], &Utc).unwrap();
    assert!(
        updated().is_empty(),
        "identical replay wrote {} rows",
        updated().len()
    );
    assert_eq!(check(&db), (128, 1024, 2));

    stale.history_changes = rows(at.timestamp_millis(), "other");
    let Change::Put(_, event) = &mut stale.history_changes[1] else {
        unreachable!()
    };
    event.history.key = "new-id-for-same-alias".into();
    event.history.input = Some(0);
    let Change::Put(_, event) = &mut stale.history_changes[3] else {
        unreachable!()
    };
    event.history.details_mut().complete = true;
    commit(&path, &mut stale, &at, &[], &Utc).unwrap();
    assert_eq!(updated(), ["call-1", "call-3"]);
    assert_eq!(
        db.query_row(
            "SELECT input FROM usage WHERE id='call-1' AND account='owner'",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        0
    );
    db.execute("DELETE FROM changes", []).unwrap();
    stale.history_changes = rows(at.timestamp_millis(), "owner");
    commit(&path, &mut stale, &at, &[], &Utc).unwrap();
    assert_eq!(updated(), ["call-1", "call-3"]);
    assert_eq!(check(&db), (128, 1024, 4));
    drop(db);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn abort_mid_batch_rolls_back_calls_counts_coverage_and_generation_before_retry() {
    let root = std::env::temp_dir().join(format!("kcb-journal-{}", uuid::Uuid::new_v4()));
    let path = root.join("scan-state.json");
    let at = DateTime::from_timestamp(1_797_314_400, 0).unwrap();
    let db = open(&path).unwrap();
    db.execute_batch(
        "CREATE TRIGGER synthetic_abort AFTER INSERT ON usage WHEN NEW.id='call-73'
        BEGIN SELECT RAISE(ABORT,'synthetic failure'); END;",
    )
    .unwrap();
    let mut state = super::super::state::fresh_state();
    state.history_changes = rows(at.timestamp_millis(), "owner");
    assert!(commit(&path, &mut state, &at, &[], &Utc).is_err());
    assert_eq!(check(&db), (0, 0, 0));
    assert_eq!(
        db.query_row("SELECT count(*) FROM account_count", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        0
    );
    assert_eq!(
        db.query_row("SELECT count(*) FROM statistics_coverage", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        0
    );
    assert_eq!(state.history_generation, 0);
    assert_eq!(state.history_changes.len(), 128);
    db.execute_batch("DROP TRIGGER synthetic_abort").unwrap();
    commit(&path, &mut state, &at, &[], &Utc).unwrap();
    assert_eq!(check(&db), (128, 1024, 1));
    assert!(state.history_changes.is_empty());
    // Replay after a lost JSON checkpoint cannot duplicate calls or move an owner.
    let mut stale = super::super::state::fresh_state();
    stale.history_changes = rows(at.timestamp_millis(), "other");
    commit(&path, &mut stale, &at, &[], &Utc).unwrap();
    assert_eq!(check(&db), (128, 1024, 2));
    assert_eq!(
        db.query_row(
            "SELECT n FROM account_count WHERE account='owner'",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        128
    );
    drop(db);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn retained_history_policy_and_tombstones_survive_bulk_replay_in_wal() {
    let root = std::env::temp_dir().join(format!("kcb-tombstone-{}", uuid::Uuid::new_v4()));
    let path = root.join("scan-state.json");
    let at = DateTime::from_timestamp(1_797_314_400, 0).unwrap();
    let db = open(&path).unwrap();
    db.pragma_update(None, "journal_mode", "WAL").unwrap();
    db.execute("UPDATE statistics_meta SET retention=30 WHERE id=1", [])
        .unwrap();
    let mut state = super::super::state::fresh_state();
    state.history_changes = rows(at.timestamp_millis() - 40 * 86_400_000, "owner");
    commit(&path, &mut state, &at, &[], &Utc).unwrap();
    assert_eq!(check(&db), (0, 0, 1));
    db.execute("UPDATE statistics_meta SET retention=NULL WHERE id=1", [])
        .unwrap();
    state.history_changes = rows(at.timestamp_millis(), "new");
    commit(&path, &mut state, &at, &[], &Utc).unwrap();
    assert_eq!(check(&db), (0, 0, 2));
    assert_eq!(
        db.query_row("SELECT count(*) FROM usage WHERE account=''", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        128
    );
    assert_eq!(
        db.pragma_query_value(None, "journal_mode", |r| r.get::<_, String>(0))
            .unwrap(),
        "wal"
    );
    drop(db);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn failure_after_automatic_erasure_rolls_back_the_whole_scan() {
    let root = std::env::temp_dir().join(format!("kcb-rollback-{}", uuid::Uuid::new_v4()));
    let path = root.join("scan-state.json");
    let at = DateTime::from_timestamp(1_797_314_400, 0).unwrap();
    let db = open(&path).unwrap();
    db.execute_batch(
        "UPDATE statistics_meta SET retention=30 WHERE id=1;
         CREATE TRIGGER stop_coverage AFTER INSERT ON statistics_coverage
         BEGIN SELECT RAISE(ABORT,'synthetic coverage failure'); END;",
    )
    .unwrap();
    let mut state = super::super::state::fresh_state();
    state.history_changes = rows(at.timestamp_millis() - 40 * 86_400_000, "owner");
    let before = serde_json::to_value(&state).unwrap();
    assert!(commit(&path, &mut state, &at, &[], &Utc).is_err());
    assert_eq!(check(&db), (0, 0, 0));
    for table in [
        "usage",
        "account_count",
        "statistics_gaps",
        "statistics_coverage",
    ] {
        let count: i64 = db
            .query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get(0))
            .unwrap();
        assert_eq!(count, 0, "{table}");
    }
    assert_eq!(serde_json::to_value(&state).unwrap(), before);
    assert_eq!(state.history_changes.len(), 128);
    db.execute("DROP TRIGGER stop_coverage", []).unwrap();
    commit(&path, &mut state, &at, &[], &Utc).unwrap();
    assert_eq!(check(&db), (0, 0, 1));
    assert_eq!(state.history_generation, 1);
    assert!(state.history_changes.is_empty());
    for (table, n) in [
        ("usage", 128),
        ("statistics_gaps", 1),
        ("statistics_coverage", 1),
    ] {
        let found: i64 = db
            .query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get(0))
            .unwrap();
        assert_eq!(found, n, "{table}");
    }
    drop(db);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn replay_considers_every_mutable_ledger_column_and_preserves_coalesced_evidence() {
    let root = std::env::temp_dir().join(format!("kcb-merge-{}", uuid::Uuid::new_v4()));
    let path = root.join("scan-state.json");
    let at = DateTime::from_timestamp(1_797_314_400, 0).unwrap();
    let db = open(&path).unwrap();
    let mut state = super::super::state::fresh_state();
    let batch = || {
        let mut entries = rows(at.timestamp_millis(), "owner");
        for entry in &mut entries[..19] {
            let Change::Put(_, event) = entry else {
                unreachable!()
            };
            event.history.parent = Some("parent".into());
            event.history.workflow = Some("workflow".into());
        }
        entries
    };
    state.history_changes = batch();
    commit(&path, &mut state, &at, &[], &Utc).unwrap();
    // Compare to the original rows for all mutable fields, independent
    // of the expression used by the UPSERT.
    db.execute_batch(
        "UPDATE usage SET parent='kept',workflow='kept' WHERE id='call-20';
        CREATE TABLE expected AS SELECT * FROM usage;",
    )
    .unwrap();
    let changes = [
        "session=NULL",
        "parent=NULL",
        "workflow=NULL",
        "time=time-1",
        "day='other'",
        "model='other'",
        "tokens=tokens+1",
        "input=0",
        "output=0",
        "cache=0",
        "rate_input=0",
        "rate_cache=1",
        "project='id'",
        "project_name='project'",
        "agent='main'",
        "raw_input=0",
        "cache_write=0",
        "reasoning=0",
        "complete=0",
    ];
    for (i, edit) in changes.iter().enumerate() {
        assert_eq!(
            db.execute(
                &format!("UPDATE usage SET {edit} WHERE id=?"),
                [format!("call-{i}")]
            )
            .unwrap(),
            1
        );
    }
    db.execute_batch(
        "CREATE TABLE changes(id TEXT);
        CREATE TRIGGER record_changes AFTER UPDATE ON usage
        BEGIN INSERT INTO changes VALUES (NEW.id); END;",
    )
    .unwrap();
    state.history_changes = batch();
    commit(&path, &mut state, &at, &[], &Utc).unwrap();
    assert_eq!(check(&db), (128, 1024, 2));
    let changed: i64 = db
        .query_row("SELECT count(*) FROM changes", [], |r| r.get(0))
        .unwrap();
    assert_eq!(changed, changes.len() as i64);
    let differences: i64 = db
        .query_row(
            "SELECT count(*) FROM (SELECT * FROM expected EXCEPT SELECT * FROM usage)",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(differences, 0);
    drop(db);
    std::fs::remove_dir_all(root).unwrap();
}
