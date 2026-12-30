use super::*;
use crate::local_usage::{history, statistics};
use chrono::{TimeZone, Utc};
use rusqlite::params;

fn ranked(n: usize, offset: usize) -> Choices {
    let db = Connection::open_in_memory().unwrap();
    let mut input = db
        .prepare(
            "WITH RECURSIVE ids(i) AS (
              SELECT 0 WHERE ?1 > 0 UNION ALL SELECT i+1 FROM ids WHERE i+1 < ?1
             ) SELECT i, 'kimi', 'owner', printf('%064x', i), 'same-name' FROM ids",
        )
        .unwrap();
    let mut rows = input.query([n as i64]).unwrap();
    let mut groups = Groups::default();
    while let Some(row) = rows.next().unwrap() {
        let i = row.get::<_, i64>(0).unwrap() as u64;
        let tokens = (i % 13 != 0).then_some(i % 7);
        groups.push(Dimension::Project, row, tokens).unwrap();
    }
    groups.finish(offset)
}

#[test]
fn returned_page_does_not_retain_the_whole_ranking() {
    for offset in [0, 100, 99_900] {
        let page = ranked(100_000, offset);
        assert_eq!(page.entries.len(), OPTIONS);
        assert!(page.entries.capacity() <= OPTIONS);
        assert_eq!(page.more, offset < 99_900);
    }
}

#[test]
fn every_page_equals_independent_full_sort_with_unknown_zero_ties_and_large_offsets() {
    for n in [0usize, 1, 99, 100, 101, 200, 201, 512, 513, 1_013] {
        let mut reference: Vec<_> = (0..n)
            .map(|i| (format!("{i:064x}"), (i % 13 != 0).then_some(i as u64 % 7)))
            .collect();
        reference.sort_by_key(|(value, amount)| (std::cmp::Reverse(*amount), value.clone()));
        let offsets =
            (0..=n)
                .step_by(OPTIONS)
                .chain([1, 99, 101, n.saturating_sub(1), n, n + 1, usize::MAX]);
        for offset in offsets {
            let page = ranked(n, offset);
            let expected = &reference[offset.min(n)..offset.saturating_add(OPTIONS).min(n)];
            assert_eq!(page.entries.len(), expected.len(), "{n} at {offset}");
            assert_eq!(page.more, offset.saturating_add(OPTIONS) < n);
            for (entry, (key, amount)) in page.entries.iter().zip(expected) {
                assert_eq!((&entry.value, entry.tokens), (key, *amount));
                assert_eq!(entry.name.as_deref(), Some("same-name"));
                assert_eq!(entry.calls, 1);
            }
        }
    }
}

#[test]
fn unknown_legacy_models_survive_the_512_key_sql_boundary_and_offsets() {
    let at = Utc.with_ymd_and_hms(2026, 12, 15, 6, 0, 0).unwrap();
    for n in [512, 513] {
        let dir = std::env::temp_dir().join(format!("kcb-alias-{}", uuid::Uuid::new_v4()));
        let path = dir.join("scan-state.json");
        let db = history::open(&path).unwrap();
        db.execute(
            "WITH RECURSIVE ids(i) AS (
             SELECT 0 UNION ALL SELECT i+1 FROM ids WHERE i+1 < ?1
             ) INSERT INTO usage(source,id,account,time,day,model,tokens,rate_input,rate_cache,complete)
             SELECT 'kimi',printf('%05d',i),'owner',?2,'2026-12-15',
                    CASE WHEN i%3=0 THEN 'old model '||i ELSE 'm-'||i END, i+1,0,0,1 FROM ids",
            params![n, at.timestamp_millis()],
        )
        .unwrap();
        let indexed = Aliases::find(&db, Dimension::Model, 0, at.timestamp_millis() + 1)
            .unwrap()
            .is_some();
        assert_eq!(indexed, n == 512);
        drop(db);
        let filter = Filter {
            model: Some(UNKNOWN.into()),
            ..Default::default()
        };
        let report = statistics::overview_at(&path, &filter, at).unwrap();
        let expected: Vec<_> = (0..n).step_by(3).map(|i| Some(i as u64 + 1)).collect();
        assert_eq!(report.current.calls as usize, expected.len());
        assert_eq!(report.facets.model.entries.len(), 1);
        assert_eq!(report.facets.model.entries[0].value, UNKNOWN);
        let mut calls = Vec::new();
        loop {
            let offset = calls.len() as u32;
            let page = statistics::page_at(&path, &filter, at, &report.snapshot, offset).unwrap();
            assert!(page.calls.iter().all(|row| row.model == UNKNOWN));
            calls.extend(page.calls.into_iter().map(|row| row.tokens));
            if !page.more {
                break;
            }
        }
        assert_eq!(calls, expected);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
