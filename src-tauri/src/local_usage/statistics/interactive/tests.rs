use super::*;
use rusqlite::Connection;
use std::time::Duration;

#[test]
fn delayed_ipc_cannot_cancel_a_newer_view_and_valid_pages_coexist() {
    let reads = Interactive::default();
    let first = reads.request(5, true).unwrap();
    let page = reads.request(5, false).unwrap();
    let choices = reads.request(5, false).unwrap();
    assert!(matches!(reads.request(4, true), Err(Error::Stale)));
    assert!(matches!(reads.request(5, true), Err(Error::Stale)));
    assert!(matches!(reads.request(6, false), Err(Error::Stale)));
    for owner in [&first, &page, &choices] {
        current(&owner.end).unwrap();
    }
    let latest = reads.request(7, true).unwrap();
    for owner in [&first, &page, &choices] {
        assert_eq!(current(&owner.end), Err(Error::Stale));
    }
    assert!(matches!(reads.request(5, false), Err(Error::Stale)));
    current(&latest.end).unwrap();
}

#[test]
fn close_is_window_scoped_and_completed_reads_do_not_accumulate() {
    let first = Interactive::default();
    let second = Interactive::default();
    let a = first.request(1, true).unwrap();
    let b = second.request(1, true).unwrap();
    for _ in 0..1000 {
        drop(first.request(1, false).unwrap());
    }
    assert_eq!(
        first
            .0
            .lock()
            .unwrap()
            .current
            .as_ref()
            .unwrap()
            .readers
            .len(),
        2
    );
    first.reload();
    assert_eq!(current(&a.end), Err(Error::Stale));
    let reloaded = first.request(1, true).unwrap();
    first.close();
    assert_eq!(current(&reloaded.end), Err(Error::Stale));
    assert!(matches!(first.request(2, true), Err(Error::Stale)));
    current(&b.end).unwrap();
}

#[tokio::test]
async fn superseded_queue_entries_settle_without_a_worker() {
    let reads = Interactive::default();
    let permits = REPORTS.acquire_many(2).await.unwrap();
    let mut previous = None;
    for id in 1..=100 {
        let next = reads.overview(id, Filter::default());
        let mut next = Box::pin(next);
        tokio::select! {
            biased;
            _ = &mut next => panic!("all workers are occupied"),
            _ = tokio::task::yield_now() => {}
        }
        if let Some(old) = previous.take() {
            assert!(matches!(
                tokio::time::timeout(Duration::from_secs(1), old).await,
                Ok(Err(Error::Stale))
            ));
        }
        previous = Some(next);
    }
    reads.close();
    assert!(matches!(previous.unwrap().await, Err(Error::Stale)));
    drop(permits);
}

#[test]
fn interruption_only_touches_the_private_reader_and_releases_its_transaction() {
    let dir = std::env::temp_dir().join(format!("kcb-cancel-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("data.sqlite");
    let writer = Connection::open(&path).unwrap();
    writer
        .execute_batch(
            "PRAGMA journal_mode=WAL; CREATE TABLE items(n); INSERT INTO items VALUES (1),(2)",
        )
        .unwrap();
    let reader = Connection::open(&path).unwrap();
    reader.execute_batch("PRAGMA query_only=ON; BEGIN").unwrap();
    let export = Connection::open(&path).unwrap();
    export.execute_batch("PRAGMA query_only=ON; BEGIN").unwrap();
    let reads = Interactive::default();
    let req = reads.request(1, true).unwrap();
    *req.handle.lock().unwrap() = Some(reader.get_interrupt_handle());
    {
        let mut stmt = reader.prepare("SELECT * FROM items").unwrap();
        let mut rows = stmt.query([]).unwrap();
        assert!(rows.next().unwrap().is_some());
        let mut other = export.prepare("SELECT * FROM items").unwrap();
        let mut valid = other.query([]).unwrap();
        assert!(valid.next().unwrap().is_some());
        writer
            .execute_batch("BEGIN IMMEDIATE; INSERT INTO items VALUES (3)")
            .unwrap();
        let _latest = reads.request(2, true).unwrap();
        assert_eq!(current(&req.end), Err(Error::Stale));
        // SQLite may finish a short step even after an interrupt. The row
        // loop's token check makes cancellation deterministic in that case.
        if let Err(e) = rows.next() {
            assert_eq!(
                e.sqlite_error_code(),
                Some(rusqlite::ErrorCode::OperationInterrupted)
            );
        }
        assert!(valid.next().unwrap().is_some());
        assert!(valid.next().unwrap().is_none());
        writer.execute_batch("COMMIT").unwrap();
    }
    drop(reader);
    drop(export);
    assert_eq!(
        writer
            .query_row("SELECT count(*) FROM items", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        3
    );
    assert_eq!(
        writer
            .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| r
                .get::<_, i64>(0))
            .unwrap(),
        0
    );
    drop(writer);
    std::fs::remove_dir_all(dir).unwrap();
}
