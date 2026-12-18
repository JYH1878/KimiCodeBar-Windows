use super::*;
use serde_json::{json, Value};
use std::fs;

fn scratch() -> PathBuf {
    let d = std::env::temp_dir().join(format!("coverage-{}", uuid::Uuid::new_v4()));
    fs::create_dir_all(&d).unwrap();
    d
}
const NOW: i64 = 1800000000000;
fn scan(h: &HarnessInput, path: &Path) -> ScanView {
    engine::scan_full(
        &[],
        h,
        path,
        NOW,
        &chrono::FixedOffset::east_opt(28800).unwrap(),
    )
}
fn oc(root: &Path, name: &str, amount: u64) -> rusqlite::Connection {
    fs::create_dir_all(root).unwrap();
    fs::write(
        root.join("auth.json"),
        json!({"shared":{"type":"api","key":name}}).to_string(),
    )
    .unwrap();
    let c = rusqlite::Connection::open(root.join("opencode.db")).unwrap();
    c.execute_batch("create table message(id text primary key,time_created integer,time_updated integer,data text)").unwrap();
    c.execute("insert into message values(?1,?2,?2,?3)",rusqlite::params![name,NOW,json!({"role":"assistant","providerID":"shared","tokens":{"input":amount},"time":{"completed":NOW}}).to_string()]).unwrap();
    c
}
#[test]
fn coverage_roots() {
    let d = scratch();
    let a = d.join("a");
    let b = d.join("b");
    oc(&a, "A", 70);
    oc(&b, "B", 30);
    let mut results = vec![];
    for (i, dirs) in [vec![a.clone(), b.clone()], vec![b, a]]
        .into_iter()
        .enumerate()
    {
        let h = HarnessInput {
            opencode_data_dirs: dirs,
            key_accounts: vec![("A".into(), "A".into()), ("B".into(), "B".into())],
            ..Default::default()
        };
        let v = scan(&h, &d.join(i.to_string()));
        results.push([
            v.for_account("A").today_tokens,
            v.for_account("B").today_tokens,
        ]);
    }
    assert_eq!(results, [[70, 30], [70, 30]]);
}
#[test]
fn coverage_opencode_revises_completed_message() {
    let root = scratch();
    let db = oc(&root, "A", 70);
    let input = HarnessInput {
        opencode_data_dirs: vec![root.clone()],
        ..Default::default()
    };
    let total = |state: &str| {
        scan(&input, &root.join(state))
            .health
            .unassigned
            .today_tokens
    };
    assert_eq!(total("state"), 70);
    db.execute(
        "UPDATE message SET time_updated=time_updated+1, data=json_set(data,'$.tokens.input',71)",
        [],
    )
    .unwrap();
    assert_eq!([total("state"), total("state"), total("fresh")], [71; 3]);
}

#[test]
fn coverage_restore() {
    let d = scratch();
    let c = oc(&d, "A", 70);
    let h = HarnessInput {
        opencode_data_dirs: vec![d.clone()],
        ..Default::default()
    };
    let full: String = c
        .query_row("select data from message", [], |r| r.get(0))
        .unwrap();
    for (idx, broken) in [
        json!({}),
        json!({"role":"assistant","time":{"completed":NOW}}),
        json!({"role":"assistant","time":{"completed":NOW},"tokens":{"input":"oops"}}),
    ]
    .into_iter()
    .enumerate()
    {
        let state = d.join(format!("state{idx}"));
        c.execute("update message set data=?1", [broken.to_string()])
            .unwrap();
        let bad = scan(&h, &state);
        c.execute("update message set data=?1", [&full]).unwrap();
        let count = |p: &Path| scan(&h, p).health.unassigned.today_tokens;
        assert_eq!(
            (
                bad.health.unassigned.measured,
                count(&state),
                count(&state),
                count(&d.join(format!("fresh{idx}")))
            ),
            (false, 70, 70, 70)
        );
    }
    c.execute(
        "update message set data=json_set(data,'$.tokens.input',0)",
        [],
    )
    .unwrap();
    let zero = scan(&h, &d.join("zero"));
    assert!(zero.health.unassigned.measured);
    assert_eq!(zero.health.unassigned.today_tokens, 0);
}

thread_local! {static EVENTS:std::cell::RefCell<Vec<Value>>=const{std::cell::RefCell::new(Vec::new())};}
pub(super) fn record(bucket: &str, e: &UsageEvent) {
    EVENTS.with(|events| {
        events
            .borrow_mut()
            .push(json!([bucket, e.ts_ms, e.model, e.tokens]))
    });
}

#[test]
fn coverage_capture() {
    let d = scratch();
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../docs/design/v113-source-coverage");
    let read = |p: &Path| serde_json::from_slice::<Value>(&fs::read(p).unwrap()).unwrap();
    let capture = std::env::var_os("KCB_COVERAGE_CAPTURE").is_some();
    let data = if capture {
        let name = read(&root.join("capture.json"));
        let name = name.as_str().unwrap();
        assert!(
            name.starts_with("capture-")
                && name
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        );
        root.join(name)
    } else {
        oc(&d.join("opencode"), "A", 70);
        d.clone()
    };
    let meta = if capture {
        read(&data.join("meta.json"))
    } else {
        json!({"now":NOW,"providers":[]})
    };
    let mut report = json!({});
    for source in ["opencode", "zcode", "codex", "kimi", "claude"] {
        let dir = data.join(source);
        let mut h = HarnessInput::default();
        let mut targets = vec![];
        match source {
            "opencode" => h.opencode_data_dirs.push(dir),
            "zcode" => {
                h.zcode_dir = Some(dir);
                for p in meta["providers"].as_array().unwrap() {
                    let k = p.as_str().unwrap().to_string();
                    h.key_accounts.push((k.clone(), k));
                }
            }
            "codex" if capture => {
                // Move only a scratch copy of the anonymized projection.
                let target = d.join("codex");
                for sub in ["sessions", "archived_sessions"] {
                    fs::create_dir_all(target.join(sub)).unwrap();
                    for file in fs::read_dir(dir.join(sub)).unwrap() {
                        let file = file.unwrap();
                        fs::copy(file.path(), target.join(sub).join(file.file_name())).unwrap();
                    }
                }
                h.codex_dir = Some(target);
            }
            "codex" => h.codex_dir = Some(dir),
            "kimi" => targets.push((dir, Attribution::default())),
            _ => h.claude_dir = Some(dir),
        }
        let path = d.join(format!("{source}.json"));
        let mut rounds = vec![];
        for round in 0..3 {
            if round == 1 && source == "codex" && capture {
                let followup = read(&root.join("followup-cache.json"));
                for id in followup["archives"].as_object().unwrap().keys() {
                    assert!(id.len() == 24 && id.bytes().all(|c| c.is_ascii_hexdigit()));
                    let name = format!("{id}.jsonl");
                    fs::rename(
                        d.join("codex/sessions").join(&name),
                        d.join("codex/archived_sessions").join(&name),
                    )
                    .unwrap();
                }
            }
            EVENTS.with(|e| e.borrow_mut().clear());
            engine::take_trace();
            let t = std::time::Instant::now();
            let view = engine::scan_full(
                &targets,
                &h,
                &path,
                meta["now"].as_i64().unwrap(),
                &chrono::FixedOffset::east_opt(28800).unwrap(),
            );
            let elapsed = t.elapsed().as_micros();
            let events = EVENTS.with(|e| e.take());
            let state = state::load_state(&path);
            if !capture && source == "opencode" {
                assert_eq!(view.health.unassigned.today_tokens, 70);
            }
            let days: std::collections::HashMap<_, _> = state
                .buckets
                .iter()
                .map(|(k, v)| (k.clone(), v.by_date.clone()))
                .collect();
            let identities = engine::take_trace();
            let panels: std::collections::HashMap<_, _> = state
                .buckets
                .keys()
                .map(|k| (k.clone(), view.for_account(k).clone()))
                .collect();
            let query_start = std::time::Instant::now();
            if capture {
                history::query_at(&path, history::HistoryFilter::default()).unwrap();
            }
            let history_query_us = query_start.elapsed().as_micros();
            let history_size = fs::metadata(history::path_for(&path)).unwrap().len();
            rounds.push(json!({"history_query_us":history_query_us,"history_size":history_size,"ids":identities,"panels":panels,"us":elapsed,"events":events,"days":days,"size":fs::metadata(&path).unwrap().len(),"health":view.health}));
        }
        report[source] = json!(rounds);
    }
    if capture {
        fs::write(
            data.join("actual.json"),
            serde_json::to_vec(&report).unwrap(),
        )
        .unwrap();
    }
}

fn zdb(root: &Path) -> rusqlite::Connection {
    let dir = root.join("cli/db");
    fs::create_dir_all(&dir).unwrap();
    let db = rusqlite::Connection::open(dir.join("db.sqlite")).unwrap();
    db.execute_batch("PRAGMA journal_mode=WAL;
 CREATE TABLE model_usage(id text primary key,logical_request_id text,attempt_index integer,session_id text,turn_id text,trace_id text,provider_id text,model_id text,completed_at integer,input_tokens integer,output_tokens integer,cache_read_input_tokens integer,computed_total_tokens integer,status text);
 CREATE TABLE dwf_run(spent_tokens integer); INSERT INTO dwf_run VALUES(100),(130);
 CREATE TABLE turn_usage(computed_total_tokens integer); INSERT INTO turn_usage VALUES(100);").unwrap();
    db
}
fn add(db: &rusqlite::Connection, id: &str, session: &str, attempt: i64, status: &str) {
    db.execute(
        "INSERT INTO model_usage VALUES (?1,?2,?3,?4,'t','trace','p','m',?5,60,10,20,70,?6)",
        rusqlite::params![format!("{id}/{attempt}"), id, attempt, session, NOW, status],
    )
    .unwrap();
}
fn mirror(root: &Path, id: &str, attempt: u64, offset: i64) {
    use std::io::Write;
    let dir = root.join("cli/rollout");
    fs::create_dir_all(&dir).unwrap();
    let date = chrono::DateTime::from_timestamp_millis(NOW + offset)
        .unwrap()
        .to_rfc3339();
    let mut f = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join("model-io-m.jsonl"))
        .unwrap();
    writeln!(f,"{}",json!({"sessionId":"s","turnId":"t","traceId":"trace","model":{"providerId":"p","modelId":"m"},"attempt":attempt,"requestId":id,"completedAt":date,"response":{"usage":{"inputTokens":60,"outputTokens":10,"cacheReadTokens":20}}})).unwrap();
}
#[test]
fn coverage_dual_source_multiplicity_and_recovery() {
    for db_first in [false, true] {
        let d = scratch();
        let h = HarnessInput {
            zcode_dir: Some(d.clone()),
            ..Default::default()
        };
        let view = || scan(&h, &d.join("state.json")).health.unassigned;
        if !db_first {
            mirror(&d, "json-a", 1, -86400000);
            assert_eq!(view().retained_tokens, 70);
            fs::create_dir_all(d.join("cli/db")).unwrap();
            fs::write(d.join("cli/db/db.sqlite"), "invalid").unwrap();
            assert!(!view().measured);
            fs::remove_file(d.join("cli/db/db.sqlite")).unwrap();
        }
        let db = zdb(&d);
        add(&db, "A", "s", 0, "completed");
        add(&db, "B", "s", 0, "completed");
        assert_eq!(view().today_tokens, 140);
        if db_first {
            mirror(&d, "json-a", 1, -5);
        }
        mirror(&d, "json-a", 1, -5);
        assert_eq!(view().retained_tokens, 140);
        mirror(&d, "json-b", 1, -20);
        assert_eq!(view().retained_tokens, 140);
        add(&db, "A", "s", 1, "cancelled");
        add(&db, "C", "s", 0, "error");
        mirror(&d, "json-a", 2, -20);
        assert_eq!(view().retained_tokens, 280);
        assert_eq!(view().retained_tokens, 280);
    }
}
#[test]
fn coverage_parallel_descendants_and_replacement() {
    let d = scratch();
    let h = HarnessInput {
        zcode_dir: Some(d.clone()),
        ..Default::default()
    };
    let view = || scan(&h, &d.join("state.json")).health.unassigned;
    let db = zdb(&d);
    for i in 0..15 {
        add(
            &db,
            &format!("request{i}"),
            &format!("child{i}"),
            0,
            "completed",
        );
    }
    add(&db, "deep", "child0/child", 0, "completed");
    assert_eq!(view().today_tokens, 1120);
    drop(db);
    fs::rename(d.join("cli/db/db.sqlite"), d.join("archive")).unwrap();
    let next = zdb(&d);
    add(&next, "deep", "child0/child", 0, "completed");
    add(&next, "new", "replacement", 0, "completed");
    assert_eq!(view().today_tokens, 1190);
    assert_eq!(view().today_tokens, 1190);
}

#[test]
fn coverage_review_same_anchor() {
    let d = scratch();
    let h = HarnessInput {
        zcode_dir: Some(d.clone()),
        ..Default::default()
    };
    let view = || {
        scan(&h, &d.join("state.json"))
            .health
            .unassigned
            .today_tokens
    };
    let db = zdb(&d);
    add(&db, "a", "a", 0, "completed");
    add(&db, "x", "x", 0, "completed");
    assert_eq!(view(), 140);
    drop(db);
    fs::rename(d.join("cli/db/db.sqlite"), d.join("old")).unwrap();
    let next = zdb(&d);
    add(&next, "b", "b", 0, "completed");
    add(&next, "x", "x", 0, "completed");
    assert_eq!(view(), 210);
}
#[test]
fn coverage_review_corrected_amount() {
    let d = scratch();
    let h = HarnessInput {
        zcode_dir: Some(d.clone()),
        ..Default::default()
    };
    let view = || {
        scan(&h, &d.join("state.json"))
            .health
            .unassigned
            .today_tokens
    };
    mirror(&d, "json-a", 1, -10);
    assert_eq!(view(), 70);
    let db = zdb(&d);
    add(&db, "a", "s", 0, "completed");
    db.execute(
        "update model_usage set input_tokens=61,computed_total_tokens=71",
        [],
    )
    .unwrap();
    assert_eq!(view(), 71);
}
#[test]
fn coverage_review_cutoff() {
    let d = scratch();
    let h = HarnessInput {
        zcode_dir: Some(d.clone()),
        ..Default::default()
    };
    mirror(&d, "json-a", 1, -HARNESS_DEDUP_MS - 1);
    assert_eq!(scan(&h, &d.join("s")).health.unassigned.retained_tokens, 0);
    let db = zdb(&d);
    add(&db, "a", "s", 0, "completed");
    db.execute(
        "update model_usage set completed_at=?1",
        [NOW - HARNESS_DEDUP_MS + 1],
    )
    .unwrap();
    assert_eq!(scan(&h, &d.join("s")).health.unassigned.retained_tokens, 0);
}

#[test]
fn coverage_other_fork_without_boundary() {
    let d = scratch();
    let h = HarnessInput {
        codex_dir: Some(d.clone()),
        ..Default::default()
    };
    let dir = d.join("archived_sessions");
    fs::create_dir_all(&dir).unwrap();
    let ts = chrono::DateTime::from_timestamp_millis(NOW).unwrap();
    let log = format!(
        "{}\n{}\n",
        json!({"type":"session_meta","payload":{"timestamp":(ts-chrono::Duration::seconds(5)).to_rfc3339(),"id":"child","forked_from_id":"parent"}}),
        json!({"timestamp":ts.to_rfc3339(),"type":"event_msg","payload":{"type":"token_count","info":{"last_token_usage":{"input_tokens":110}}}})
    );
    fs::write(dir.join("child.jsonl"), log).unwrap();
    for _ in 0..2 {
        let v = scan(&h, &d.join("state"));
        assert_eq!(v.health.unassigned.today_tokens, 0);
        assert!(!v.health.unassigned.measured);
    }
}
#[test]
fn coverage_other_oc_collision() {
    let d = scratch();
    let a = d.join("a");
    let b = d.join("b");
    oc(&a, "shared", 10);
    oc(&b, "shared", 20);
    let h = HarnessInput {
        opencode_data_dirs: vec![a, b],
        ..Default::default()
    };
    assert_eq!(scan(&h, &d.join("s")).health.unassigned.today_tokens, 30);
}
#[test]
fn coverage_other_claude_partial_id() {
    let d = scratch();
    let h = HarnessInput {
        claude_dir: Some(d.clone()),
        ..Default::default()
    };
    let dir = d.join("projects/p/subagents/w/subagents");
    fs::create_dir_all(&dir).unwrap();
    let line = |request: Option<&str>| {
        format!(
            "{}\n",
            json!({"type":"assistant","timestamp":chrono::DateTime::from_timestamp_millis(NOW).unwrap().to_rfc3339(),"requestId":request,"message":{"id":"m","usage":{"output_tokens":10}}})
        )
    };
    let view = || scan(&h, &d.join("s")).health.unassigned.today_tokens;
    fs::write(dir.join("a.jsonl"), line(None)).unwrap();
    assert_eq!(view(), 10);
    fs::write(dir.join("b.jsonl"), line(Some("r"))).unwrap();
    assert_eq!(view(), 10);
    fs::write(dir.join("c.jsonl"), line(Some("retry"))).unwrap();
    assert_eq!(view(), 20);
}

#[test]
fn coverage_large_panel_rebuilds_old_ledgers() {
    let d = scratch();
    let db = zdb(&d);
    let h = HarnessInput {
        zcode_dir: Some(d.clone()),
        ..Default::default()
    };
    let path = d.join("state");
    add(&db, "big", "s", 0, "completed");
    db.execute(
        "update model_usage set input_tokens=1014841026,computed_total_tokens=1014841036",
        [],
    )
    .unwrap();
    let scan_now = || scan(&h, &path);
    let v = scan_now();
    let panel = v.for_account(UNASSIGNED_BUCKET);
    assert_eq!(panel.today_tokens, 1014841036);
    assert_eq!(panel.by_model[0].tokens, 1014841036);
    assert_eq!(
        serde_json::to_value(panel).unwrap()["today_tokens"],
        1014841036
    );
    for version in [6, 10, 11, 12, 13, 14] {
        let mut old = state::load_state(&path);
        old.version = version;
        old.buckets.clear();
        state::save_state(&path, &old).unwrap();
        for _ in 0..2 {
            assert_eq!(scan_now().health.unassigned.today_tokens, 1014841036);
        }
        assert_eq!(state::load_state(&path).version, state::STATE_VERSION);
    }
}

#[test]
fn coverage_final_revision() {
    let d = scratch();
    let db = zdb(&d);
    add(&db, "a", "s", 0, "completed");
    let h = HarnessInput {
        zcode_dir: Some(d.clone()),
        ..Default::default()
    };
    let view = || scan(&h, &d.join("state")).health.unassigned.today_tokens;
    assert_eq!(view(), 70);
    db.execute_batch("UPDATE model_usage SET input_tokens=61,computed_total_tokens=71")
        .unwrap();
    assert_eq!(view(), 71);
    assert_eq!(view(), 71);
}
#[test]
fn coverage_final_sdk_model() {
    let d = scratch();
    let dir = d.join("cli/log");
    fs::create_dir_all(&dir).unwrap();
    let date = chrono::DateTime::from_timestamp_millis(NOW)
        .unwrap()
        .to_rfc3339();
    let row = json!({"event":"model.sdk.stream.completed","timestamp":date,"spanId":"span","context":{"modelId":"m1","providerId":"p","requestId":"mirror","attempt":1,"usage":{"inputTokens":60,"outputTokens":10}}});
    fs::write(dir.join("log.jsonl"), format!("{row}\n")).unwrap();
    let h = HarnessInput {
        zcode_dir: Some(d.clone()),
        ..Default::default()
    };
    let view = || {
        scan(&h, &d.join("state"))
            .for_account(UNASSIGNED_BUCKET)
            .clone()
    };
    assert_eq!(view().today_tokens, 70);
    let db = zdb(&d);
    add(&db, "a", "s", 0, "completed");
    db.execute_batch("ALTER TABLE model_usage ADD COLUMN span_id TEXT;UPDATE model_usage SET span_id='span',turn_id=NULL,model_id='m2'").unwrap();
    for _ in 0..2 {
        let v = view();
        assert_eq!(v.today_tokens, 70);
        assert_eq!(v.by_model.len(), 1);
        assert_eq!(v.by_model[0].model, "m2");
    }
}
#[test]
fn coverage_final_no_session() {
    let d = scratch();
    let a = d.join("a");
    let b = d.join("b");
    oc(&a, "shared", 10);
    oc(&b, "shared", 10);
    let h = HarnessInput {
        opencode_data_dirs: vec![a, b],
        ..Default::default()
    };
    for _ in 0..2 {
        assert_eq!(scan(&h, &d.join("s")).health.unassigned.today_tokens, 20);
    }
}

#[test]
fn coverage_extended_complete_span() {
    let d = scratch();
    let dir = d.join("cli/log");
    fs::create_dir_all(&dir).unwrap();
    let date = chrono::DateTime::from_timestamp_millis(NOW)
        .unwrap()
        .to_rfc3339();
    let row = json!({"event":"model.sdk.stream.completed","timestamp":date,"sessionId":"s","turnId":"t","traceId":"trace","spanId":"span","context":{"modelId":"alias","providerId":"p","requestId":"mirror","attempt":1,"usage":{"inputTokens":60,"outputTokens":10}}});
    fs::write(dir.join("log.jsonl"), format!("{row}\n")).unwrap();
    let h = HarnessInput {
        zcode_dir: Some(d.clone()),
        ..Default::default()
    };
    let view = || scan(&h, &d.join("state")).health.unassigned.today_tokens;
    assert_eq!(view(), 70);
    let db = zdb(&d);
    add(&db, "a", "s", 0, "completed");
    db.execute_batch(
        "ALTER TABLE model_usage ADD COLUMN span_id TEXT;UPDATE model_usage SET span_id='span'",
    )
    .unwrap();
    assert_eq!(view(), 70);
    assert_eq!(scan(&h, &d.join("new")).health.unassigned.today_tokens, 70);
}

#[test]
fn coverage_zcode_database_span_backfill_reconciles_booked_sdk() {
    let root = scratch();
    let input = HarnessInput {
        zcode_dir: Some(root.clone()),
        ..Default::default()
    };
    let state = root.join("state");
    let db = zdb(&root);
    add(&db, "a", "s", 0, "completed");
    db.execute_batch("ALTER TABLE model_usage ADD COLUMN span_id TEXT")
        .unwrap();
    write_sdk_span(&root, "p", 1, "span");
    assert_eq!(scan(&input, &state).health.unassigned.today_tokens, 140);

    db.execute("UPDATE model_usage SET span_id='span'", [])
        .unwrap();
    let incremental = scan(&input, &state);
    let restarted = scan(&input, &state);
    let fresh = scan(&input, &root.join("fresh"));
    assert_eq!(
        [&incremental, &restarted, &fresh].map(|view| view.health.unassigned.today_tokens),
        [70; 3]
    );
    for view in [incremental, restarted, fresh] {
        let models = &view.for_account(UNASSIGNED_BUCKET).by_model;
        assert_eq!(models.len(), 1);
        assert_eq!(models[0].model, "m");
    }
}

#[test]
fn coverage_zcode_database_request_backfill_keeps_row_identity() {
    let root = scratch();
    let input = HarnessInput {
        zcode_dir: Some(root.clone()),
        ..Default::default()
    };
    let state = root.join("state");
    let db = zdb(&root);
    add(&db, "a", "s", 0, "completed");
    db.execute("UPDATE model_usage SET logical_request_id=NULL", [])
        .unwrap();
    assert_eq!(scan(&input, &state).health.unassigned.today_tokens, 70);

    db.execute(
        "UPDATE model_usage SET logical_request_id='learned',input_tokens=61,computed_total_tokens=71",
        [],
    )
    .unwrap();
    let paths = [state.clone(), state, root.join("fresh")];
    assert_eq!(
        paths.map(|path| scan(&input, &path).health.unassigned.today_tokens),
        [71; 3]
    );
}

#[test]
fn coverage_zcode_database_timestamp_correction_reenters_window() {
    let root = scratch();
    let input = HarnessInput {
        zcode_dir: Some(root.clone()),
        ..Default::default()
    };
    let state = root.join("state");
    let db = zdb(&root);
    add(&db, "a", "s", 0, "completed");
    db.execute(
        "UPDATE model_usage SET completed_at=?1",
        [NOW - HARNESS_DEDUP_MS - 1],
    )
    .unwrap();
    assert_eq!(scan(&input, &state).health.unassigned.retained_tokens, 0);

    db.execute("UPDATE model_usage SET completed_at=?1", [NOW])
        .unwrap();
    let paths = [state.clone(), state, root.join("fresh")];
    assert_eq!(
        paths.map(|path| scan(&input, &path).health.unassigned.today_tokens),
        [70; 3]
    );
}

#[test]
fn coverage_zcode_database_account_switch_keeps_historical_revision() {
    let root = scratch();
    let input = HarnessInput {
        zcode_dir: Some(root.clone()),
        key_accounts: vec![
            ("old-key".into(), "old".into()),
            ("new-key".into(), "new".into()),
        ],
        ..Default::default()
    };
    let state = root.join("state");
    let config = root.join("v2/config.json");
    fs::create_dir_all(config.parent().unwrap()).unwrap();
    let switch_key = |key| {
        fs::write(
            &config,
            json!({"provider":{"p":{"options":{"apiKey":key}}}}).to_string(),
        )
        .unwrap()
    };
    switch_key("old-key");
    let db = zdb(&root);
    add(&db, "a", "s", 0, "completed");
    let totals = || {
        let view = scan(&input, &state);
        ["old", "new"].map(|id| view.for_account(id).today_tokens)
    };
    assert_eq!(totals(), [70, 0]);
    switch_key("new-key");
    assert_eq!(totals(), [70, 0]);

    db.execute(
        "UPDATE model_usage SET input_tokens=61,computed_total_tokens=71",
        [],
    )
    .unwrap();
    add(&db, "b", "s", 0, "completed");
    assert_eq!([totals(), totals()], [[71, 70]; 2]);
}

#[test]
fn coverage_zcode_sdk_span_replay() {
    let mut totals = Vec::new();
    for request_id in [None, Some(Value::Null)] {
        let root = scratch();
        let dir = root.join("cli/log");
        fs::create_dir_all(&dir).unwrap();
        let date = chrono::DateTime::from_timestamp_millis(NOW)
            .unwrap()
            .to_rfc3339();
        let mut row = json!({
            "event":"model.sdk.stream.completed", "timestamp":date,
            "sessionId":"s", "turnId":"t", "traceId":"trace", "spanId":"span",
            "context":{"modelId":"alias", "providerId":"p", "attempt":1,
                "usage":{"inputTokens":60,"outputTokens":10}}
        });
        if let Some(id) = request_id {
            row["context"]["requestId"] = id;
        }
        let line = format!("{row}\n");
        let log = dir.join("log.jsonl");
        fs::write(&log, &line).unwrap();
        let input = HarnessInput {
            zcode_dir: Some(root.clone()),
            ..Default::default()
        };
        let total = |name: &str| {
            scan(&input, &root.join(name))
                .health
                .unassigned
                .today_tokens
        };
        assert_eq!(total("state"), 70);
        let db = zdb(&root);
        add(&db, "a", "s", 0, "completed");
        db.execute_batch(
            "ALTER TABLE model_usage ADD COLUMN span_id TEXT; UPDATE model_usage SET span_id='span'",
        )
        .unwrap();
        assert_eq!(total("state"), 70);
        fs::write(&log, line.repeat(2)).unwrap();
        // scan_full loads persisted state on every call.
        totals.push([total("state"), total("fresh"), total("state")]);
        fs::write(dir.join("copy.jsonl"), &line).unwrap();
        totals.push([total("state"), total("fresh-with-copy"), total("state")]);
    }
    assert_eq!(totals, [[70; 3]; 4]);
}

#[test]
fn coverage_zcode_three_projections_in_any_order() {
    for order in [
        [0, 1, 2],
        [0, 2, 1],
        [1, 0, 2],
        [1, 2, 0],
        [2, 0, 1],
        [2, 1, 0],
    ] {
        let root = scratch();
        let input = HarnessInput {
            zcode_dir: Some(root.clone()),
            ..Default::default()
        };
        for source in order {
            match source {
                0 => {
                    let db = zdb(&root);
                    add(&db, "db-a", "s", 0, "completed");
                    db.execute_batch("ALTER TABLE model_usage ADD COLUMN span_id TEXT; UPDATE model_usage SET span_id='span'").unwrap();
                }
                1 => write_sdk_span(&root, "p", 1, "span"),
                2 => mirror(&root, "rollout-a", 1, -1),
                _ => unreachable!(),
            }
            scan(&input, &root.join("state"));
        }
        for state in ["state", "fresh", "state"] {
            let view = scan(&input, &root.join(state)).for_account(UNASSIGNED_BUCKET);
            assert_eq!(
                (view.today_tokens, view.yesterday_tokens),
                (70, 0),
                "{order:?}"
            );
            assert_eq!(view.by_model.len(), 1);
            assert_eq!(view.by_model[0].model, "m");
        }
    }
}

fn write_sdk_span(root: &Path, provider: &str, attempt: u64, span: &str) {
    let dir = root.join("cli/log");
    fs::create_dir_all(&dir).unwrap();
    let date = chrono::DateTime::from_timestamp_millis(NOW)
        .unwrap()
        .to_rfc3339();
    let row = json!({
        "event":"model.sdk.stream.completed", "timestamp":date,
        "sessionId":"s", "turnId":"t", "traceId":"trace", "spanId":span,
        "context":{"modelId":"alias","providerId":provider,"attempt":attempt,
            "usage":{"inputTokens":60,"outputTokens":10}}
    });
    fs::write(
        dir.join(format!("{provider}-{attempt}-{span}.jsonl")),
        format!("{row}\n"),
    )
    .unwrap();
}

#[test]
fn coverage_zcode_span_scoped_by_provider_and_attempt() {
    let root = scratch();
    let input = HarnessInput {
        zcode_dir: Some(root.clone()),
        ..Default::default()
    };
    for (provider, attempt, span) in [
        ("p", 1, "span"),
        ("q", 1, "span"),
        ("p", 2, "span"),
        ("p", 1, "other"),
    ] {
        write_sdk_span(&root, provider, attempt, span);
    }
    let db = zdb(&root);
    add(&db, "db-a", "s", 0, "completed");
    db.execute_batch(
        "ALTER TABLE model_usage ADD COLUMN span_id TEXT; UPDATE model_usage SET span_id='span'",
    )
    .unwrap();
    for state in ["state", "state", "fresh"] {
        let view = scan(&input, &root.join(state)).for_account(UNASSIGNED_BUCKET);
        assert_eq!(view.today_tokens, 280);
        assert_eq!(view.by_model.len(), 2);
        assert!(view
            .by_model
            .iter()
            .any(|m| m.model == "m" && m.tokens == 70));
    }
}

#[test]
fn coverage_extended_kimi_tree() {
    let d = scratch();
    let root = d.join("sessions");
    for (path, n) in [
        ("main", 10),
        ("main/agents/a", 20),
        ("main/agents/a/agents/b", 30),
    ] {
        let dir = root.join("workspace").join(path);
        fs::create_dir_all(&dir).unwrap();
        let usage = json!({"inputOther":n,"output":1,"inputCacheRead":0,"inputCacheCreation":0});
        let row = json!({"type":"usage.record","model":"__secondary__","usageScope":"turn","time":NOW,"usage":usage});
        let step = json!({"type":"context.append_loop_event","event":{"type":"step.end","usage":usage,"llmStreamDurationMs":100},"time":NOW});
        fs::write(dir.join("wire.jsonl"), format!("{step}\n{row}\n")).unwrap();
    }
    for _ in 0..2 {
        let view = engine::scan_full(
            &[(root.clone(), Attribution::default())],
            &HarnessInput::default(),
            &d.join("s"),
            NOW,
            &chrono::FixedOffset::east_opt(28800).unwrap(),
        );
        assert_eq!(view.health.unassigned.today_tokens, 63);
    }
}

#[test]
fn coverage_extended_oc_tree() {
    let d = scratch();
    let db = oc(&d, "A", 70);
    db.execute_batch("ALTER TABLE message ADD COLUMN session_id TEXT; UPDATE message SET session_id='root';
    CREATE TABLE session(id TEXT,parent_id TEXT); INSERT INTO session VALUES('root',NULL),('child','root'),('deep','child');
    INSERT INTO message SELECT 'b',time_created,time_updated,data,'child' FROM message WHERE id='A';
    INSERT INTO message SELECT 'c',time_created,time_updated,data,'deep' FROM message WHERE id='A';
    CREATE TABLE part(message_id TEXT,data TEXT); INSERT INTO part SELECT id,json_set(data,'$.type','step-finish') FROM message;").unwrap();
    let h = HarnessInput {
        opencode_data_dirs: vec![d.clone()],
        ..Default::default()
    };
    for _ in 0..2 {
        assert_eq!(scan(&h, &d.join("s")).health.unassigned.today_tokens, 210);
    }
}

#[path = "zcode_pairing_tests.rs"]
mod zcode_pairing_tests;

#[path = "zcode_replay_tests.rs"]
mod zcode_replay_tests;

#[test]
fn coverage_opencode_cross_database_revisions_converge() {
    let root = scratch();
    let a = root.join("a");
    let b = root.join("b");
    let db_a = oc(&a, "shared", 70);
    let db_b = oc(&b, "shared", 70);
    for db in [&db_a, &db_b] {
        db.execute_batch(
            "ALTER TABLE message ADD COLUMN session_id TEXT;
             UPDATE message SET session_id='session'",
        )
        .unwrap();
    }
    let harness = HarnessInput {
        opencode_data_dirs: vec![a, b],
        ..Default::default()
    };
    let state = root.join("state");
    let total = |path: &Path| scan(&harness, path).health.unassigned.today_tokens;
    assert_eq!(total(&state), 70);
    db_b.execute(
        "UPDATE message SET data=json_set(data,'$.tokens.input',71)",
        [],
    )
    .unwrap();
    assert_eq!([total(&state), total(&root.join("fresh-before"))], [141; 2]);

    db_a.execute(
        "UPDATE message SET data=json_set(data,'$.tokens.input',71)",
        [],
    )
    .unwrap();
    assert_eq!(
        [
            total(&state),
            total(&state),
            total(&root.join("fresh-after"))
        ],
        [71; 3]
    );
    drop(db_a);
    drop(db_b);
    let old = NOW + chrono::Duration::days(365).num_milliseconds();
    let history_total = || {
        engine::scan_full(&[], &harness, &state, old, &chrono::Utc);
        history_tokens(&state)
    };
    for dir in ["a", "b"] {
        fs::rename(root.join(dir), root.join(format!("archived-{dir}"))).unwrap();
    }
    assert_eq!(history_total(), 71);
    for dir in ["a", "b"] {
        fs::rename(root.join(format!("archived-{dir}")), root.join(dir)).unwrap();
    }
    assert_eq!(history_total(), 71);
    for (dir, expected) in [("b", 101), ("a", 30)] {
        let db = rusqlite::Connection::open(root.join(dir).join("opencode.db")).unwrap();
        db.execute(
            "UPDATE message SET data=json_set(data,'$.tokens.input',30)",
            [],
        )
        .unwrap();
        drop(db);
        assert_eq!(history_total(), expected);
    }
    fs::remove_dir_all(&root).unwrap();
}

fn history_tokens(path: &Path) -> u64 {
    let page = serde_json::to_value(history::query_at(path, Default::default()).unwrap()).unwrap();
    page["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["tokens"].as_u64().unwrap())
        .sum()
}

#[test]
fn coverage_claude_anonymous_fragment_reconsiders_request_binding() {
    let root = scratch();
    let input = HarnessInput {
        claude_dir: Some(root.clone()),
        ..Default::default()
    };
    let dir = root.join("projects/project");
    fs::create_dir_all(&dir).unwrap();
    let timestamp = chrono::DateTime::from_timestamp_millis(NOW)
        .unwrap()
        .to_rfc3339();
    let add =
        |file, request, tokens| {
            fs::write(
            dir.join(file),
            format!("{}\n", json!({
                "type":"assistant", "timestamp":timestamp, "requestId":request,
                "message":{"id":"message", "model":"claude", "usage":{"output_tokens":tokens}}
            })),
        ).unwrap();
        };
    add("a.jsonl", None::<&str>, 12);
    let state = root.join("state");
    let total = |path: &Path| scan(&input, path).health.unassigned.today_tokens;
    assert_eq!(total(&state), 12);
    add("b.jsonl", Some("first"), 10);
    assert_eq!(total(&state), 12);
    add("c.jsonl", Some("second"), 14);
    assert_eq!(
        [total(&state), total(&state), total(&root.join("fresh"))],
        [24; 3]
    );
    let archive = root.join("archive");
    fs::rename(root.join("projects"), &archive).unwrap();
    let old = NOW + chrono::Duration::days(90).num_milliseconds();
    let run = || {
        engine::scan_full(&[], &input, &state, old, &chrono::Utc);
        history_tokens(&state)
    };
    assert_eq!(run(), 24);
    fs::create_dir_all(&dir).unwrap();
    // A stale copy of the first named fragment cannot drop the second request.
    fs::copy(archive.join("project/b.jsonl"), dir.join("copy.jsonl")).unwrap();
    assert_eq!(run(), 24);
    fs::remove_file(&state).unwrap();
    assert_eq!(run(), 24);
    add("d.jsonl", Some("third"), 10);
    assert_eq!(run(), 34);
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn history_survives_source_and_cache_removal_for_all_harnesses() {
    let root = scratch();
    let state_path = root.join("scan-state.json");
    let kimi = root.join("kimi/sessions");
    let claude = root.join("claude");
    let codex = root.join("codex");
    let zcode = root.join("zcode");
    let opencode = root.join("opencode");
    let marker = "PRIVATE_LEDGER_MARKER_38C40D";
    let kimi_log = kimi.join(marker).join("main/wire.jsonl");
    let claude_log = claude.join("projects/a.jsonl");
    let codex_log = codex.join("sessions/a.jsonl");
    for path in [&kimi_log, &claude_log, &codex_log] {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
    }
    fs::write(
        &kimi_log,
        format!(
            "{}\n",
            json!({
                "type":"usage.record","model":"kimi-code/k3","time":NOW,
                "usage":{"inputOther":60,"output":10},"prompt":marker
            })
        ),
    )
    .unwrap();
    let timestamp = chrono::DateTime::from_timestamp_millis(NOW)
        .unwrap()
        .to_rfc3339();
    fs::write(&claude_log, format!("{}\n", json!({
        "type":"assistant","sessionId":"shared","timestamp":timestamp,
        "message":{"id":"c1","model":"claude-opus-4-6","usage":{"input_tokens":60,"output_tokens":10},"content":marker}
    }))).unwrap();
    fs::write(
        &codex_log,
        format!(
            "{}\n{}\n",
            json!({"type":"session_meta","payload":{"id":"shared","cwd":marker}}),
            json!({"type":"event_msg","timestamp":timestamp,"payload":{"type":"token_count","info":{
                "last_token_usage":{"input_tokens":60,"output_tokens":10}
            }}})
        ),
    )
    .unwrap();
    {
        let db = oc(&opencode, "A", 70);
        db.execute_batch("ALTER TABLE message ADD COLUMN session_id TEXT; UPDATE message SET session_id='shared'").unwrap();
    }
    {
        let db = zdb(&zcode);
        add(&db, "z-db", "shared", 0, "completed");
    }
    let harness = HarnessInput {
        claude_dir: Some(claude.clone()),
        codex_dir: Some(codex.clone()),
        zcode_dir: Some(zcode.clone()),
        opencode_data_dirs: vec![opencode.clone()],
        key_accounts: vec![
            ("A".into(), "account-a".into()),
            ("B".into(), "account-b".into()),
        ],
        ..Default::default()
    };
    let run = |now| {
        engine::scan_full(
            &[(kimi.clone(), Attribution::default())],
            &harness,
            &state_path,
            now,
            &chrono::Utc,
        )
    };
    let page = |filter| {
        serde_json::to_value(
            history::query_at(&state_path, serde_json::from_value(filter).unwrap()).unwrap(),
        )
        .unwrap()
    };
    let check = |expected| {
        let summary = page(json!({}));
        let rows = summary["sessions"].as_array().unwrap();
        assert_eq!(rows.len(), 5);
        for row in rows {
            assert_eq!(
                (row["tokens"].as_u64(), row["calls"].as_u64()),
                (Some(70 * expected), Some(expected))
            );
            let session = row["session"].as_str().expect("source session");
            assert_eq!(session.len(), 64);
            let detail =
                page(json!({"source":row["source"], "account":row["account"], "session":session}));
            let calls = detail["calls"].as_array().unwrap();
            assert_eq!(calls.len() as u64, expected);
            assert!(calls.iter().all(|call| call["tokens"] == 70));
        }
        assert!(!summary.to_string().contains(marker));
    };

    let db_path = history::path_for(&state_path);
    fs::create_dir(&db_path).unwrap();
    let failed = run(NOW);
    assert_eq!(failed.health.state, ScanStatus::Partial);
    assert!(
        !state_path.exists(),
        "failed transaction must leave cursors at their prior position"
    );
    fs::remove_dir(&db_path).unwrap();
    for _ in 0..2 {
        let view = run(NOW);
        assert_eq!(view.health.unassigned.today_tokens, 280);
        assert_eq!(view.for_account("account-a").today_tokens, 70);
        check(1);
    }
    let directories = [kimi.parent().unwrap(), &claude, &codex, &zcode, &opencode];
    for (i, dir) in directories.iter().enumerate() {
        fs::rename(dir, root.join(format!("archive-{i}"))).unwrap();
    }
    let isolated_empty = run(NOW);
    assert_eq!(isolated_empty.health.unassigned.today_tokens, 280);
    fs::remove_file(&state_path).unwrap();
    let cold = run(NOW);
    assert_eq!(cold.health.unassigned.today_tokens, 280);
    assert_eq!(cold.for_account("account-a").today_tokens, 70);
    check(1);

    for (i, dir) in directories.iter().enumerate() {
        fs::rename(root.join(format!("archive-{i}")), dir).unwrap();
    }
    fs::write(&state_path, r#"{"version":15,"buckets":{}}"#).unwrap();
    for _ in 0..2 {
        let restored = run(NOW);
        assert_eq!(restored.health.unassigned.today_tokens, 280);
        assert_eq!(restored.for_account("account-a").today_tokens, 70);
        check(1);
    }
    let aged = run(NOW + chrono::Duration::days(33).num_milliseconds());
    assert_eq!(aged.health.unassigned.retained_tokens, 0);
    assert_eq!(aged.for_account("account-a").today_tokens, 0);
    check(1);

    for (i, dir) in directories.iter().enumerate() {
        fs::rename(dir, root.join(format!("long-archive-{i}"))).unwrap();
    }
    let long_now = NOW + chrono::Duration::days(365).num_milliseconds();
    run(long_now);
    check(1);
    fs::remove_file(&state_path).unwrap();
    run(long_now);
    check(1);
    for (i, dir) in directories.iter().enumerate() {
        fs::rename(root.join(format!("long-archive-{i}")), dir).unwrap();
    }
    run(long_now);
    check(1);
    fs::remove_file(&state_path).unwrap();
    run(long_now);
    check(1);

    // Book independent calls in the same sessions after the sources return.
    let append = |path: &Path, event: Value| {
        use std::io::Write;
        let mut file = fs::OpenOptions::new().append(true).open(path).unwrap();
        writeln!(file, "{event}").unwrap();
    };
    append(
        &kimi_log,
        json!({"type":"usage.record","model":"kimi-code/k3","time":long_now,
        "usage":{"inputOther":60,"output":10}}),
    );
    let later = chrono::DateTime::from_timestamp_millis(long_now)
        .unwrap()
        .to_rfc3339();
    append(
        &claude_log,
        json!({"type":"assistant","sessionId":"shared","timestamp":later,
        "message":{"id":"c2","model":"claude-opus-4-6","usage":{"input_tokens":60,"output_tokens":10}}}),
    );
    append(
        &codex_log,
        json!({"type":"event_msg","timestamp":later,"payload":{"type":"token_count","info":{
            "last_token_usage":{"input_tokens":60,"output_tokens":10}
        }}}),
    );
    let db = rusqlite::Connection::open(opencode.join("opencode.db")).unwrap();
    db.execute(
        "INSERT INTO message SELECT 'second', ?1, ?1, data, session_id FROM message",
        [long_now],
    )
    .unwrap();
    drop(db);
    let db = rusqlite::Connection::open(zcode.join("cli/db/db.sqlite")).unwrap();
    add(&db, "second", "shared", 1, "completed");
    db.execute(
        "UPDATE model_usage SET completed_at=?1 WHERE id='second/1'",
        [long_now],
    )
    .unwrap();
    drop(db);
    run(long_now);
    check(2);

    let bytes = fs::read(&db_path).unwrap();
    assert!(!bytes
        .windows(marker.len())
        .any(|window| window == marker.as_bytes()));
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn history_keeps_reconciled_identity_when_one_projection_is_gone() {
    let root = scratch();
    let input = HarnessInput {
        zcode_dir: Some(root.clone()),
        ..Default::default()
    };
    let db = zdb(&root);
    add(&db, "a", "s", 0, "completed");
    db.execute_batch(
        "ALTER TABLE model_usage ADD COLUMN span_id TEXT; UPDATE model_usage SET model_id='alias'",
    )
    .unwrap();
    write_sdk_span(&root, "p", 1, "sdk-a");
    let state = root.join("scan-state.json");
    let tokens = || scan(&input, &state).health.unassigned.today_tokens;
    assert_eq!(tokens(), 70);
    db.execute("UPDATE model_usage SET span_id='db-b'", [])
        .unwrap();
    fs::remove_file(&state).unwrap();
    assert_eq!(tokens(), 140);
    assert_eq!(tokens(), 140);
    db.execute(
        "UPDATE model_usage SET span_id='sdk-a', input_tokens=63, computed_total_tokens=73",
        [],
    )
    .unwrap();
    fs::remove_file(&state).unwrap();
    assert_eq!(tokens(), 73);
    db.execute(
        "UPDATE model_usage SET span_id='db-b', input_tokens=65, computed_total_tokens=75",
        [],
    )
    .unwrap();
    assert_eq!(tokens(), 145);
    db.execute(
        "UPDATE model_usage SET span_id='sdk-a', input_tokens=60, computed_total_tokens=70",
        [],
    )
    .unwrap();
    assert_eq!(tokens(), 70);
    drop(db);
    fs::rename(root.join("cli/db/db.sqlite"), root.join("gone.sqlite")).unwrap();
    fs::remove_file(&state).unwrap();
    assert_eq!(tokens(), 70);
    assert_eq!(tokens(), 70);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn history_retains_opencode_revisions_and_historical_account_after_rebuild() {
    let root = scratch();
    let db = oc(&root, "A", 70);
    let input = HarnessInput {
        opencode_data_dirs: vec![root.clone()],
        key_accounts: vec![
            ("A".into(), "account-a".into()),
            ("B".into(), "account-b".into()),
        ],
        ..Default::default()
    };
    let state = root.join("scan-state.json");
    assert_eq!(
        scan(&input, &state).for_account("account-a").today_tokens,
        70
    );
    fs::write(
        root.join("auth.json"),
        json!({"shared":{"type":"api","key":"B"}}).to_string(),
    )
    .unwrap();
    db.execute(
        "UPDATE message SET time_updated=time_updated+1, data=json_set(data,'$.tokens.input',73)",
        [],
    )
    .unwrap();
    fs::remove_file(&state).unwrap();
    let revised = scan(&input, &state);
    assert_eq!(revised.for_account("account-a").today_tokens, 73);
    assert_eq!(revised.for_account("account-b").today_tokens, 0);
    history::erase_account(&state, "account-a").unwrap();
    fs::remove_file(&state).unwrap();
    let after_delete = scan(&input, &state);
    assert_eq!(after_delete.for_account("account-a").today_tokens, 0);
    assert_eq!(after_delete.for_account("account-b").today_tokens, 0);
    let db_file = fs::read(history::path_for(&state)).unwrap();
    assert!(!db_file
        .windows(b"account-a".len())
        .any(|window| window == b"account-a"));
    drop(db);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn history_replays_zcode_sdk_after_dedup_expiry() {
    for gap in [0, 3, 31, 33, 40, 90, 365] {
        let root = scratch();
        let input = HarnessInput {
            zcode_dir: Some(root.clone()),
            ..Default::default()
        };
        let db = zdb(&root);
        add(&db, "a", "s", 0, "completed");
        db.execute_batch(
            "ALTER TABLE model_usage ADD COLUMN span_id TEXT;
             UPDATE model_usage SET span_id='sdk-a', model_id='alias'",
        )
        .unwrap();
        write_sdk_span(&root, "p", 1, "sdk-a");
        drop(db);

        let state = root.join("scan-state.json");
        let run = |day| {
            engine::scan_full(
                &[],
                &input,
                &state,
                NOW + chrono::Duration::days(day).num_milliseconds(),
                &chrono::Utc,
            );
            let summary =
                serde_json::to_value(history::query_at(&state, Default::default()).unwrap())
                    .unwrap();
            let mut totals = (0, 0);
            for row in summary["sessions"].as_array().unwrap() {
                let filter = json!({"source":row["source"], "account":row["account"], "session":row["session"]});
                let detail =
                    history::query_at(&state, serde_json::from_value(filter).unwrap()).unwrap();
                let detail = serde_json::to_value(detail).unwrap();
                let calls = detail["calls"].as_array().unwrap();
                assert_eq!(calls.len() as u64, row["calls"].as_u64().unwrap());
                let tokens = calls
                    .iter()
                    .map(|call| call["tokens"].as_u64().unwrap())
                    .sum::<u64>();
                assert_eq!(tokens, row["tokens"].as_u64().unwrap());
                totals.0 += calls.len();
                totals.1 += tokens;
            }
            totals
        };
        let initial = run(0);
        fs::rename(root.join("cli"), root.join("archived-cli")).unwrap();
        fs::remove_file(&state).unwrap();
        let missing = run(1);
        let aged = run(gap);
        fs::create_dir(root.join("cli")).unwrap();
        fs::rename(root.join("archived-cli/log"), root.join("cli/log")).unwrap();
        let replayed = run(gap + 1);
        let repeated = run(gap + 2);
        fs::remove_file(&state).unwrap();
        let rebuilt = run(gap + 3);
        fs::remove_dir_all(&root).unwrap();
        assert_eq!(
            [initial, missing, aged, replayed, repeated, rebuilt],
            [(1, 70); 6],
            "SDK-only recovery after {gap} days"
        );
    }
}

#[test]
fn history_reconciles_old_zcode_projections_and_upgrades_v16() {
    for order in [[0, 1, 2], [1, 2, 0], [2, 0, 1], [3, 3, 3]] {
        let root = scratch();
        let db = zdb(&root);
        add(&db, "a", "s", 0, "completed");
        db.execute_batch(
            "ALTER TABLE model_usage ADD COLUMN span_id TEXT;
             UPDATE model_usage SET span_id='sdk-a'",
        )
        .unwrap();
        write_sdk_span(&root, "p", 1, "sdk-a");
        mirror(&root, "rollout-a", 1, -1);
        drop(db);
        let input = HarnessInput {
            zcode_dir: Some(root.clone()),

            key_accounts: vec![
                ("old-key".into(), "old-account".into()),
                ("new-key".into(), "new-account".into()),
            ],
            ..Default::default()
        };
        let state = root.join("scan-state.json");
        let run = |input: &HarnessInput, day| {
            engine::scan_full(
                &[],
                input,
                &state,
                NOW + chrono::Duration::days(day).num_milliseconds(),
                &chrono::Utc,
            );
            serde_json::to_value(history::query_at(&state, Default::default()).unwrap()).unwrap()
                ["sessions"]
                .clone()
        };
        let config = root.join("v2/config.json");
        fs::create_dir_all(config.parent().unwrap()).unwrap();
        let switch_key = |key| {
            fs::write(
                &config,
                json!({"provider":{"p":{"options":{"apiKey":key}}}}).to_string(),
            )
            .unwrap()
        };
        switch_key("old-key");
        let original = run(&input, 0);
        assert_eq!(original[0]["tokens"], 70);
        assert_eq!(original[0]["account"], "old-account");
        // The v16 schema contains identical call, pair and seen evidence,
        // preceding the span index. Keep the existing ledger and v16 cursor.
        let ledger = rusqlite::Connection::open(history::path_for(&state)).unwrap();
        ledger
            .execute_batch("DROP TABLE pair_span; PRAGMA user_version=6;")
            .unwrap();
        let mut cursor: Value = serde_json::from_slice(&fs::read(&state).unwrap()).unwrap();
        cursor["version"] = json!(16);
        fs::write(&state, cursor.to_string()).unwrap();

        let dirs = ["db", "log", "rollout"];
        for dir in dirs {
            fs::rename(root.join("cli").join(dir), root.join(dir)).unwrap();
        }
        assert_eq!(run(&input, 90), original);
        switch_key("new-key");
        for (i, source) in order.into_iter().enumerate() {
            if source == 3 {
                if i == 0 {
                    for dir in dirs {
                        fs::rename(root.join(dir), root.join("cli").join(dir)).unwrap();
                    }
                }
            } else {
                let name = dirs[source];
                fs::rename(root.join(name), root.join("cli").join(name)).unwrap();
            }
            if i == 1 {
                fs::remove_file(&state).unwrap();
            }
            assert_eq!(run(&input, 91 + i as i64), original, "{order:?}");
        }
        let db = rusqlite::Connection::open(root.join("cli/db/db.sqlite")).unwrap();
        for (span, amount, expected) in
            [("conflict", 63, 143), ("sdk-a", 63, 73), ("sdk-a", 60, 70)]
        {
            db.execute(
                "UPDATE model_usage SET span_id=?1, input_tokens=?2, computed_total_tokens=?2+10",
                rusqlite::params![span, amount],
            )
            .unwrap();
            fs::remove_file(&state).unwrap();
            let sessions = run(&input, 365);
            assert_eq!(
                sessions
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|row| row["tokens"].as_u64().unwrap())
                    .sum::<u64>(),
                expected
            );
        }
        assert_eq!(run(&input, 365), original);
        write_sdk_span(&root, "p", 2, "sdk-a");
        run(&input, 365);
        assert_eq!(
            history_tokens(&state),
            140,
            "a distinct attempt is billable"
        );
        fs::remove_file(&state).unwrap();
        run(&input, 365);
        assert_eq!(history_tokens(&state), 140);
        drop(db);
        drop(ledger);
        fs::remove_dir_all(&root).unwrap();
    }
}
