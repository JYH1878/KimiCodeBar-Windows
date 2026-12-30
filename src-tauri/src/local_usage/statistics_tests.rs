//! All fixtures live in a unique scratch directory. No default CLI homes,
//! credentials, desktop handles, source network clients or real app state.
use super::*;
use chrono::{FixedOffset, Utc};
use rusqlite::{params, Connection};
use serde_json::{json, Value};
use std::fs;

const NOW: i64 = 1_800_000_000_000;
struct Fixture {
    root: PathBuf,
    path: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!("kcb-statistics-{}", uuid::Uuid::new_v4()));
        fs::create_dir(&root).unwrap();
        Self {
            path: root.join("scan-state.json"),
            root,
        }
    }
    fn log(&self, name: &str, lines: &[Value]) {
        let path = self.root.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(
            path,
            lines.iter().map(|v| format!("{v}\n")).collect::<String>(),
        )
        .unwrap();
    }
    fn scan(&self, now: i64) -> ScanView {
        engine::scan_full(
            &[(self.root.join("kimi/sessions"), Attribution::default())],
            &HarnessInput {
                claude_dir: Some(self.root.join("claude")),
                codex_dir: Some(self.root.join("codex")),
                zcode_dir: Some(self.root.join("zcode")),
                opencode_data_dirs: vec![self.root.join("oc")],
                ..Default::default()
            },
            &self.path,
            now,
            &Utc,
        )
    }
    fn ledger(&self) -> Connection {
        history::open(&self.path).unwrap()
    }
    fn zdb(&self) -> Connection {
        let dir = self.root.join("zcode/cli/db");
        fs::create_dir_all(&dir).unwrap();
        let db = Connection::open(dir.join("db.sqlite")).unwrap();
        db.execute_batch(
            "CREATE TABLE model_usage(id TEXT PRIMARY KEY,logical_request_id TEXT,attempt_index INTEGER,
             session_id TEXT,turn_id TEXT,trace_id TEXT,provider_id TEXT,model_id TEXT,completed_at INTEGER,
             input_tokens INTEGER,output_tokens INTEGER,cache_read_input_tokens INTEGER,
             computed_total_tokens INTEGER,status TEXT,cache_write_input_tokens INTEGER,
             project_id TEXT,agent_id TEXT,span_id TEXT);"
        ).unwrap();
        db
    }
    fn oc(&self) -> Connection {
        let dir = self.root.join("oc");
        fs::create_dir_all(&dir).unwrap();
        let db = Connection::open(dir.join("opencode.db")).unwrap();
        db.execute_batch(
            "CREATE TABLE message(id TEXT PRIMARY KEY,time_created INTEGER,data TEXT,session_id TEXT);
             CREATE TABLE session(id TEXT PRIMARY KEY,directory TEXT);
             INSERT INTO session VALUES('session','D:/sensitive-parent/demo');"
        ).unwrap();
        db
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.root).unwrap();
    }
}

fn timestamp(ms: i64) -> String {
    chrono::DateTime::from_timestamp_millis(ms)
        .unwrap()
        .to_rfc3339()
}

fn wire(time: i64) -> Value {
    json!({"type":"usage.record","time":time,"model":"kimi-code/k3",
        "cwd":"D:/sensitive-parent/demo", "agentId":"private-agent",
        "usage":{"inputOther":10,"output":2,"inputCacheRead":7,"inputCacheCreation":1},
        "prompt":"private-dialog"})
}

fn rollout(time: i64) -> Value {
    json!({"sessionId":"s","turnId":"t","traceId":"trace",
        "requestId":"rollout","attempt":1, "completedAt":timestamp(time),
        "model":{"providerId":"p","modelId":"m"},
        "response":{"usage":{"inputTokens":18,"outputTokens":2,"cacheReadTokens":7,"cacheWriteTokens":1}}})
}

fn insert_z(db: &Connection, time: i64) {
    db.execute(
        "INSERT INTO model_usage VALUES ('db', 'request',0,'s','t','trace','p','m',?1,
            18,2,7,20,'completed',1,'private-project','private-agent',NULL)",
        [time],
    )
    .unwrap();
}

fn fill_sources(f: &Fixture, time: i64) {
    f.log("kimi/sessions/workspace/session/wire.jsonl", &[wire(time)]);
    let msg = |usage: Value| {
        json!({
            "type":"assistant","message":{"id":"msg","model":"opus","usage":usage,"content":"private-dialog"},
            "requestId":"req","sessionId":"session","agentId":"private-agent",
            "cwd":"D:/other-parent/demo","timestamp":timestamp(time)
        })
    };
    f.log(
        "claude/projects/p/session.jsonl",
        &[
            msg(json!({"input_tokens":10,"cache_read_input_tokens":7})),
            msg(json!({"output_tokens":2,"cache_creation_input_tokens":1})),
        ],
    );
    f.log("codex/sessions/test.jsonl", &[
        json!({"type":"session_meta","payload":{"id":"test","cwd":"D:/sensitive-parent/demo","source":"cli"}}),
        json!({"type":"turn_context","payload":{"model":"coder"}}),
        json!({"type":"event_msg","timestamp":timestamp(time),"payload":{"type":"token_count",
            "info":{"last_token_usage":{"input_tokens":18,"output_tokens":2,"cached_input_tokens":7}}}}),
    ]);
    f.oc().execute("INSERT INTO message VALUES ('msg',?1,?2,'session')",
        params![time,json!({"role":"assistant","modelID":"oc","agent":"build",
            "time":{"completed":time},"tokens":{"input":10,"output":1,"reasoning":1,"cache":{"read":7,"write":1}}}).to_string()]).unwrap();
    insert_z(&f.zdb(), time);
    f.log("zcode/cli/rollout/model-io-s.jsonl", &[rollout(time)]);
}

#[test]
fn sources_preserve_distinct_inputs_caches_and_private_dimensions_across_replay() {
    let f = Fixture::new();
    fill_sources(&f, NOW);
    for i in 0..3 {
        if i == 2 {
            fs::remove_file(&f.path).unwrap();
        }
        let view = f.scan(NOW);
        assert_eq!(view.health.state, ScanStatus::Ok);
        assert_eq!(view.health.unassigned.today_tokens, 100);
        let db = f.ledger();
        let mut stmt = db
            .prepare(
                "SELECT source,raw_input,output,cache,cache_write,reasoning,tokens,
            complete,project,project_name,agent FROM usage ORDER BY source",
            )
            .unwrap();
        let mut rows = stmt.query([]).unwrap();
        let mut projects = Vec::new();
        for (name, input, output, write, reasoning) in [
            ("claude", 10, 2, Some(1), None),
            ("codex", 18, 2, None, None),
            ("kimi", 10, 2, Some(1), None),
            ("opencode", 10, 1, Some(1), Some(1)),
            ("zcode", 18, 2, Some(1), None),
        ] {
            let row = rows.next().unwrap().unwrap();
            assert_eq!(row.get::<_, String>(0).unwrap(), name);
            for (idx, expected) in [
                Some(input),
                Some(output),
                Some(7),
                write,
                reasoning,
                Some(20),
                Some(1),
            ]
            .into_iter()
            .enumerate()
            {
                assert_eq!(
                    row.get::<_, Option<i64>>(idx + 1).unwrap(),
                    expected,
                    "{name}, column {idx}"
                );
            }
            let project = row.get::<_, String>(8).unwrap();
            assert_eq!(project.len(), 64);
            if name != "zcode" {
                assert_eq!(row.get::<_, String>(9).unwrap(), "demo");
            }
            projects.push(project);
            let agent = row.get::<_, String>(10).unwrap();
            assert!(agent.starts_with("agent-") || matches!(agent.as_str(), "build" | "main"));
        }
        assert!(rows.next().unwrap().is_none());
        assert_ne!(projects[0], projects[1]);
        assert_eq!(projects[1], projects[2]);
        assert_eq!(projects[2], projects[3]);
        for file in [history::path_for(&f.path), f.path.clone()] {
            let bytes = fs::read(file).unwrap();
            for marker in [
                "sensitive-parent",
                "other-parent",
                "private-dialog",
                "private-agent",
                "private-project",
            ] {
                assert!(
                    !bytes.windows(marker.len()).any(|s| s == marker.as_bytes()),
                    "{marker}"
                );
            }
        }
    }
}

#[test]
fn missing_counters_are_not_reported_as_zero() {
    let f = Fixture::new();
    f.log(
        "kimi/sessions/w/s/wire.jsonl",
        &[
            json!({"type":"usage.record","time":NOW,"usage":{"inputOther":1,"output":0}}),
            json!({"type":"usage.record","time":NOW+1}),
        ],
    );
    f.log(
        "claude/projects/p/test.jsonl",
        &[json!({"type":"assistant","timestamp":timestamp(NOW),
        "message":{"id":"x","usage":{"input_tokens":8}}})],
    );
    f.scan(NOW + 10);
    let db = f.ledger();
    let parts = db
        .prepare("SELECT raw_input,output,cache,cache_write,complete FROM usage ORDER BY tokens")
        .unwrap()
        .query_map([], |r| {
            Ok([
                r.get::<_, Option<i64>>(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get(4)?,
            ])
        })
        .unwrap()
        .collect::<rusqlite::Result<Vec<_>>>()
        .unwrap();
    assert_eq!(
        parts,
        [
            [None, None, None, None, Some(0)],
            [Some(1), Some(0), None, None, Some(0)],
            [Some(8), None, None, None, Some(0)]
        ]
    );
}

#[test]
fn codex_cache_deltas_require_a_matching_baseline_and_survive_incremental_turns() {
    let f = Fixture::new();
    let mut lines = vec![
        json!({"type":"session_meta","payload":{"id":"s","cwd":"/work/project",
        "source":{"subagent":{"thread_spawn":{"agent_role":"worker"}}}}}),
    ];
    for (i, (n, cached)) in [
        (10, Some(4)),
        (20, Some(7)),
        (30, None),
        (40, Some(17)),
        (50, Some(20)),
        (50, Some(15)), // stale counter on a repeated snapshot
        (60, Some(22)),
        (70, Some(14)), // cannot trust the next delta from this regression
        (80, Some(24)),
        (90, Some(27)),
    ]
    .into_iter()
    .enumerate()
    {
        lines.push(
            json!({"type":"event_msg","timestamp":timestamp(NOW+i as i64),
            "payload":{"type":"token_count","info":{"total_token_usage":{
                "input_tokens":n,"cached_input_tokens":cached,"output_tokens":n/10}}}}),
        );
        f.log("codex/sessions/session.jsonl", &lines);
        f.scan(NOW + 10);
    }
    let db = f.ledger();
    let rows = db.prepare("SELECT cache FROM usage WHERE project_name='project' AND agent='worker' AND tokens=11 ORDER BY time")
        .unwrap().query_map([],|r| r.get::<_,Option<i64>>(0)).unwrap().collect::<rusqlite::Result<Vec<_>>>().unwrap();
    assert_eq!(
        rows,
        [
            Some(4),
            Some(3),
            None,
            None,
            Some(3),
            Some(2),
            None,
            None,
            Some(3)
        ]
    );
}

#[test]
fn upgrade_v7_keeps_legacy_history_without_inventing_dimensions() {
    let f = Fixture::new();
    let old = Connection::open(history::path_for(&f.path)).unwrap();
    old.execute_batch(
        "CREATE TABLE usage(source TEXT,id TEXT,account TEXT,session TEXT,parent TEXT,time INTEGER,
            day TEXT,model TEXT,tokens INTEGER,input INTEGER,output INTEGER,cache INTEGER,
            rate_input INTEGER,rate_cache INTEGER,file_alias TEXT,workflow TEXT,copy_proof TEXT,
            PRIMARY KEY(source,id)) WITHOUT ROWID;
         CREATE TABLE generation(id INTEGER PRIMARY KEY,value INTEGER);
         INSERT INTO generation VALUES(1,42);
         PRAGMA user_version=7;
         INSERT INTO usage(source,id,account,time,day,model,tokens,input,output,cache,rate_input,rate_cache)
           VALUES('kimi','same','a',1800000000000,'2027-01-15','k3',50,40,10,0,40,0);"
    ).unwrap();
    drop(old);
    for _ in 0..2 {
        let db = f.ledger();
        let row = db
            .query_row(
                "SELECT account,tokens,project,agent,raw_input,cache_write,complete FROM usage",
                [],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, i64>(1)?,
                        r.get::<_, Option<String>>(2)?,
                        r.get::<_, Option<String>>(3)?,
                        r.get::<_, Option<i64>>(4)?,
                        r.get::<_, Option<i64>>(5)?,
                        r.get::<_, Option<i64>>(6)?,
                    ))
                },
            )
            .unwrap();
        assert_eq!(row, ("a".into(), 50, None, None, None, None, None));
        assert_eq!(
            db.query_row("SELECT value FROM generation", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            42
        );
        let old_page = history::query_at(&f.path, Default::default()).unwrap();
        assert_eq!(
            serde_json::to_value(old_page).unwrap()["sessions"][0]["tokens"],
            50
        );
    }
}

#[test]
fn project_keys_keep_unix_case_and_discard_unsafe_names() {
    use dimensions::Project;
    let project = |path| Project::directory(path).unwrap();
    assert_eq!(project("D:/Repo/demo").id, project(r"d:\repo\DEMO\").id);
    assert_ne!(project("/Repo/demo").id, project("/repo/demo").id);
    assert_eq!(project("/work/=SUM(2)").name, None);
    assert_eq!(project("/work/sk-demo").name, None);
    assert_eq!(project("/home/username").name, None);
    assert!(Project::directory("not a path").is_none());
    assert!(Project::directory("/code/../secret").is_none());
    assert_eq!(history::safe_model("sk-dangerous"), "unknown");
    assert_eq!(history::safe_model("=2+3"), "unknown");
    assert_eq!(
        date_key(NOW, &FixedOffset::east_opt(0).unwrap()),
        Some("2027-01-15".into())
    );
}

use statistics::{overview_at, page_at, Filter};

fn instant(ms: i64) -> DateTime<Utc> {
    Utc.timestamp_millis_opt(ms).unwrap()
}

fn five_dimensions() -> Filter {
    Filter {
        days: 90,
        account: Some("a0".to_owned()),
        project: Some(format!("{:064x}", 0)),
        agent: Some("build".to_owned()),
        model: Some("m0".to_owned()),
        source: Some("opencode".to_owned()),
        day: None,
    }
}

// Deterministic dimensions intersect every 300th row. Ties on time
// deliberately exercise the stable source + id sort across page boundaries.
fn populate(f: &Fixture, n: i64) {
    let db = f.ledger();
    db.pragma_update(None, "cache_size", -32768).unwrap();
    db.execute("WITH RECURSIVE seq(i) AS (SELECT 0 UNION ALL SELECT i+1 FROM seq WHERE i+1<?1)
        INSERT INTO usage(source,id,account,time,day,model,tokens,rate_input,rate_cache,
            project,project_name,agent,raw_input,output,cache,cache_write,reasoning,complete,session)
        SELECT CASE i%5 WHEN 0 THEN 'opencode' WHEN 1 THEN 'claude' WHEN 2 THEN 'codex'
            WHEN 3 THEN 'kimi' ELSE 'zcode' END,
            printf('%064x',i), 'a'||(i%4), ?2-(i%90)*86400000,
            date(?2/1000-(i%90)*86400,'unixepoch'), 'm'||(i%10),20,0,0,
            printf('%064x',i%50), 'demo', CASE i%3 WHEN 0 THEN 'build' WHEN 1 THEN 'plan' ELSE 'explore' END,
            CASE i%5 WHEN 2 THEN 18 WHEN 4 THEN 18 ELSE 10 END,
            2,7,CASE i%5 WHEN 2 THEN NULL ELSE 1 END,
            CASE i%5 WHEN 0 THEN 0 END,1,printf('%064x',i/10)
        FROM seq",params![n,NOW]).unwrap();
}

#[test]
fn local_midnight_periods_rankings_and_day_drill_use_one_interval() {
    let f = Fixture::new();
    let tz = FixedOffset::east_opt(8 * 3600).unwrap();
    let midnight = tz.with_ymd_and_hms(2026, 3, 1, 0, 0, 0).unwrap();
    let ms = midnight.timestamp_millis();
    let now = midnight + chrono::Duration::hours(1);
    f.log(
        "kimi/sessions/w/s/wire.jsonl",
        &[
            wire(ms - 13 * 86400000 - 1), // immediately before the previous seven-day range
            wire(ms - 13 * 86400000),
            wire(ms - 7 * 86400000),
            wire(ms - 1),
            wire(ms),
            wire(now.timestamp_millis()),
            wire(now.timestamp_millis() + 1),
        ],
    );
    // Stored UTC day and reporting day intentionally differ.
    f.scan(now.timestamp_millis());
    for (days, total, previous) in [
        (1, 40, Some(20)),
        (7, 60, Some(40)),
        (30, 120, None),
        (90, 120, None),
    ] {
        let r = overview_at(
            &f.path,
            &Filter {
                days,
                ..Default::default()
            },
            now,
        )
        .unwrap();
        assert_eq!(r.days.len(), days as usize);
        assert_eq!(r.current.tokens, Some(total));
        assert_eq!(r.previous.tokens, previous);
        assert!(r.current.ongoing);
        assert!(!r.previous.ongoing);
        assert_eq!(r.days.last().unwrap().tokens, Some(40));
        assert_eq!(r.facets.project.entries[0].tokens, Some(total));
        assert_eq!(r.facets.model.entries[0].tokens, Some(total));
        assert_eq!(r.current.parts.input.tokens, Some(total / 2));
        assert_eq!(r.current.parts.cache_write.tokens, Some(total / 20));
        assert_eq!(r.current.parts.cache_read.known, total / 20);
        assert_eq!(
            r.page.calls.iter().filter_map(|c| c.tokens).sum::<u64>(),
            total
        );
    }
    let f1 = Filter {
        day: ms_to_day(ms - 1, &tz),
        ..Default::default()
    };
    let yesterday = overview_at(&f.path, &f1, now).unwrap();
    assert_eq!(yesterday.current.from.to_string(), "2026-02-28");
    assert_eq!(yesterday.current.tokens, Some(20));
    assert_eq!(yesterday.days.len(), 1);
    assert!(!yesterday.current.ongoing);
    assert!(overview_at(
        &f.path,
        &Filter {
            day: ms_to_day(ms - 7 * 86400000, &tz),
            ..f1
        },
        now
    )
    .is_err());
    assert!(overview_at(
        &f.path,
        &Filter {
            days: 0,
            ..Default::default()
        },
        now
    )
    .is_err());
}

fn ms_to_day(ms: i64, tz: &FixedOffset) -> Option<NaiveDate> {
    Some(tz.timestamp_millis_opt(ms).single()?.date_naive())
}

#[test]
fn empty_unknown_partial_and_continuously_observed_zero_are_distinct() {
    let f = Fixture::new();
    let begin = Utc
        .with_ymd_and_hms(2026, 1, 31, 0, 0, 0)
        .unwrap()
        .timestamp_millis();
    let read = |ms, days| {
        serde_json::to_value(
            overview_at(
                &f.path,
                &Filter {
                    days,
                    ..Default::default()
                },
                instant(ms),
            )
            .unwrap(),
        )
        .unwrap()
    };
    let absent = read(begin, 1);
    assert!(absent["current"]["tokens"].is_null());
    assert_eq!(absent["days"][0]["coverage"], "missing");
    f.log(
        "kimi/sessions/w/s/wire.jsonl",
        &[json!({"type":"not_usage"})],
    );
    f.scan(begin);
    let zero = read(begin, 1);
    assert_eq!(zero["current"]["coverage"], "zero");
    assert_eq!(zero["current"]["tokens"], 0);
    assert_eq!(zero["current"]["calls"], 0);
    assert!(zero["previous"]["tokens"].is_null());
    let absent_source = overview_at(
        &f.path,
        &Filter {
            days: 1,
            source: Some("codex".into()),
            ..Default::default()
        },
        instant(begin),
    )
    .unwrap();
    assert_eq!(absent_source.current.tokens, None);
    for i in 1..=96 {
        f.scan(begin + i * 900_000);
    }
    let next = begin + 86_400_000;
    assert_eq!(read(next, 1)["previous"]["coverage"], "zero");
    assert_eq!(read(next, 7)["days"][5]["tokens"], 0);
    assert_eq!(read(next, 7)["current"]["coverage"], "partial");
    assert!(read(next, 7)["current"]["tokens"].is_null());
    let later = next + 3_600_000;
    f.scan(later);
    let gap = read(later, 1);
    assert_eq!(gap["current"]["coverage"], "partial");
    assert!(gap["current"]["tokens"].is_null());
    assert!(gap["days"][0]["tokens"].is_null());
    assert_eq!(gap["previous"]["tokens"], 0);
}

#[test]
fn incomplete_observations_and_unknown_projects_are_never_confirmed_zero() {
    let f = Fixture::new();
    let start = Utc.with_ymd_and_hms(2026, 2, 1, 0, 1, 0).unwrap();
    let ts = start.timestamp_millis();
    f.log(
        "kimi/sessions/wire.jsonl",
        &[json!({"type":"usage.record","time":ts})],
    );
    f.scan(ts);
    let filter = Filter {
        days: 1,
        ..Default::default()
    };
    let report = overview_at(&f.path, &filter, start).unwrap();
    assert_eq!(report.current.tokens, None);
    assert_eq!(report.page.calls[0].tokens, None);
    assert_eq!(report.current.parts.cache_write.known, 0);
    let known = Filter {
        project: Some("known".into()),
        ..filter.clone()
    };
    assert_eq!(
        overview_at(&f.path, &known, start).unwrap().current.tokens,
        None
    );
    let unknown = Filter {
        project: Some("unknown".into()),
        ..filter
    };
    assert_eq!(
        overview_at(&f.path, &unknown, start).unwrap().current.calls,
        1
    );
}

#[test]
fn all_dimensions_pagination_and_stale_snapshots() {
    let f = Fixture::new();
    populate(&f, 18001);
    let filter = five_dimensions();
    let now = instant(NOW);
    let report = overview_at(&f.path, &filter, now).unwrap();
    assert_eq!(report.current.calls, 61);
    assert_eq!(report.current.tokens, Some(1220));
    assert_eq!(report.current.parts.input.tokens, Some(610));
    assert_eq!(report.current.parts.output.tokens, Some(122));
    assert_eq!(report.current.parts.cache_read.tokens, Some(427));
    assert_eq!(report.current.parts.cache_write.tokens, Some(61));
    assert_eq!(report.current.parts.reasoning.tokens, Some(0));
    assert_eq!(report.page.calls.len(), 30);
    assert!(report.page.more);
    let get = |offset| page_at(&f.path, &filter, now, &report.snapshot, offset).unwrap();
    assert_eq!(get(0).calls, report.page.calls);
    let second = get(30);
    assert!(second.more);
    assert_eq!(second.calls.len(), 30);
    let last = get(60);
    assert_eq!(last.calls.len(), 1);
    assert!(!last.more);
    assert!(get(61).calls.is_empty());
    assert!(get(u32::MAX).calls.is_empty());
    assert_eq!(
        [report.page, second, last]
            .iter()
            .flat_map(|p| &p.calls)
            .filter_map(|c| c.tokens)
            .sum::<u64>(),
        1220
    );
    let changed = Filter {
        account: None,
        ..filter.clone()
    };
    assert_eq!(
        page_at(&f.path, &changed, now, &report.snapshot, 30).unwrap_err(),
        statistics::Error::Stale
    );
    f.ledger()
        .execute("UPDATE generation SET value=value+1", [])
        .unwrap();
    assert_eq!(
        page_at(&f.path, &filter, now, &report.snapshot, 30).unwrap_err(),
        statistics::Error::Stale
    );
    let attempted_sql = Filter {
        model: Some("x' OR 1=1 --".into()),
        ..filter
    };
    assert_eq!(
        overview_at(&f.path, &attempted_sql, now)
            .unwrap()
            .current
            .calls,
        0
    );
}

#[test]
fn benchmark_100k_and_verify_indexed_plans() {
    let f = Fixture::new();
    let timer = Instant::now();
    populate(&f, 100_000);
    println!(
        "seed 100000: {:?}, db_bytes={}, sqlite={}",
        timer.elapsed(),
        fs::metadata(history::path_for(&f.path)).unwrap().len(),
        rusqlite::version()
    );
    let now = instant(NOW);
    let full = Filter {
        days: 90,
        ..Default::default()
    };
    let filtered = five_dimensions();
    for filter in [&full, &filtered] {
        let summary_plan =
            statistics::plans(&f.ledger(), filter, NOW - 180 * 86_400_000, NOW + 1, false);
        println!("summary plan: {summary_plan:?}");
        assert!(summary_plan
            .iter()
            .any(|s| s.contains("SEARCH usage USING") && s.contains("time>")));
        assert!(summary_plan.iter().all(|s| !s.contains("SCAN usage")));
        let plan = statistics::plans(&f.ledger(), filter, NOW - 90 * 86_400_000, NOW + 1, true);
        println!("plan: {plan:?}");
        assert!(plan.iter().any(|s| s.contains("SEARCH usage USING")
            && s.contains("INDEX usage_")
            && s.contains("time>")));
        let expected = if filter.project.is_some() {
            "usage_project_time"
        } else {
            "usage_time"
        };
        assert!(plan.iter().any(|s| s.contains(expected)));
        assert!(plan.iter().any(|s| s.contains("PRIMARY KEY")));
        assert!(plan.iter().all(|s| !s.contains("SCAN usage")));
    }
    for run in 1..=3 {
        let started = Instant::now();
        let report = overview_at(&f.path, &full, now).unwrap();
        let elapsed_full = started.elapsed();
        assert_eq!(report.current.calls, 100_000);
        assert_eq!(report.current.tokens, Some(2_000_000));
        assert_eq!(report.days.len(), 90);
        assert_eq!(report.page.calls.len(), 30);
        assert_eq!(report.facets.project.entries.len(), 50);
        assert_eq!(report.current.parts.cache_write.known, 80_000);
        let started = Instant::now();
        let result = overview_at(&f.path, &filtered, now).unwrap();
        let elapsed_filter = started.elapsed();
        assert_eq!(result.current.calls, 334);
        assert_eq!(result.current.tokens, Some(6680));
        let started = Instant::now();
        let last = page_at(&f.path, &full, now, &report.snapshot, 99_990).unwrap();
        let elapsed_page = started.elapsed();
        assert!(!last.more);
        assert_eq!(last.calls.len(), 10);
        let started = Instant::now();
        let second = page_at(&f.path, &full, now, &report.snapshot, 30).unwrap();
        let elapsed_second = started.elapsed();
        assert_eq!(second.calls.len(), 30);
        println!("run={run} 90d={elapsed_full:?} dimensions={elapsed_filter:?} page2={elapsed_second:?} offset99990={elapsed_page:?}");
    }
}

#[test]
fn idle_tray_scan_never_opens_a_statistics_reader() {
    let f = Fixture::new();
    statistics::STATISTICS_READS.with(|counter| counter.set(0));
    fill_sources(&f, NOW);
    for n in 0..3 {
        assert_eq!(f.scan(NOW + n * 180000).health.unassigned.today_tokens, 100);
        history::query_at(&f.path, Default::default()).unwrap();
    }
    assert_eq!(statistics::STATISTICS_READS.with(|c| c.get()), 0);
    assert_eq!(
        overview_at(&f.path, &Filter::default(), instant(NOW + 400000))
            .unwrap()
            .current
            .tokens,
        Some(100)
    );
    assert_eq!(statistics::STATISTICS_READS.with(|c| c.get()), 1);
}

#[test]
fn both_exports_match_every_page_and_summary_under_all_five_filters() {
    let f = Fixture::new();
    populate(&f, 18001);
    let filter = five_dimensions();
    let now = instant(NOW);
    let report = overview_at(&f.path, &filter, now).unwrap();
    let mut expected = Vec::new();
    loop {
        let page = page_at(
            &f.path,
            &filter,
            now,
            &report.snapshot,
            expected.len() as u32,
        )
        .unwrap();
        expected.extend(page.calls);
        if !page.more {
            break;
        }
    }
    assert_eq!(expected.len(), 61);
    for format in [statistics::Format::Csv, statistics::Format::Json] {
        let saved = statistics::export_at(&f.path, &filter, &report.snapshot, format, now).unwrap();
        let data = fs::read_to_string(f.root.join("exports").join(&saved.file)).unwrap();
        assert_eq!(saved.calls, report.current.calls);
        match format {
            statistics::Format::Json => {
                let rows: Value = serde_json::from_str(&data).unwrap();
                assert_eq!(rows, serde_json::to_value(&expected).unwrap());
                assert_eq!(
                    rows.as_array()
                        .unwrap()
                        .iter()
                        .map(|c| c["tokens"].as_u64().unwrap())
                        .sum::<u64>(),
                    1220
                );
            }
            statistics::Format::Csv => {
                assert!(data.starts_with("\u{feff}time,source,account,project,"));
                assert!(data.ends_with("\r\n"));
                let rows: Vec<_> = data.lines().skip(1).collect();
                assert_eq!(rows.len(), expected.len());
                let mut sum = [0u64; 5];
                for (line, call) in rows.into_iter().zip(&expected) {
                    let fields: Vec<_> = line.split(',').map(|s| s.trim_matches('"')).collect();
                    assert_eq!(fields.len(), 15);
                    assert_eq!(fields[0], call.time.to_string());
                    assert_eq!(
                        &fields[1..7],
                        [
                            "opencode",
                            "a0",
                            filter.project.as_deref().unwrap(),
                            "demo",
                            "build",
                            "m0"
                        ]
                    );
                    for (dst, field) in sum.iter_mut().zip(&fields[7..12]) {
                        *dst += field.parse::<u64>().unwrap();
                    }
                    assert_eq!(&fields[12..], ["0", "false", "true"]);
                }
                assert_eq!(sum, [1220, 610, 122, 427, 61]);
            }
        }
    }
    assert_eq!(fs::read_dir(f.root.join("exports")).unwrap().count(), 2);
}

#[test]
fn exported_unknowns_stay_null_sensitive_inputs_are_absent_and_errors_return_no_file() {
    let f = Fixture::new();
    let now = instant(NOW);
    let mut line = wire(NOW);
    line["model"] = json!("sk-do-not-store");
    line["usage"] = json!({"inputOther":12,"output":0});
    line["cwd"] = json!("D:/sensitive-parent/示例");
    f.log("kimi/sessions/w/s/wire.jsonl", &[line]);
    f.scan(NOW);
    let filter = Filter::default();
    let report = overview_at(&f.path, &filter, now).unwrap();
    let save = |format| statistics::export_at(&f.path, &filter, &report.snapshot, format, now);
    let dir = f.root.join("exports");
    fs::write(&dir, "unrelated file").unwrap();
    assert_eq!(
        save(statistics::Format::Csv).unwrap_err(),
        statistics::Error::ExportFailed
    );
    assert_eq!(fs::read_to_string(&dir).unwrap(), "unrelated file");
    fs::remove_file(&dir).unwrap();
    for format in [statistics::Format::Json, statistics::Format::Csv] {
        let receipt = save(format).unwrap();
        let data = fs::read_to_string(dir.join(receipt.file)).unwrap();
        for marker in [
            "D:/",
            "sensitive-parent",
            "sk-do-not-store",
            "private-agent",
            "private-dialog",
        ] {
            assert!(!data.contains(marker), "{marker}");
        }
        assert!(data.contains("示例"));
        match format {
            statistics::Format::Json => {
                let parsed: Value = serde_json::from_str(&data).unwrap();
                assert_eq!(parsed[0]["output"], 0);
                assert!(parsed[0]["cache_read"].is_null());
                assert!(parsed[0]["cache_write"].is_null());
                assert_eq!(parsed[0]["complete"], false);
            }
            statistics::Format::Csv => assert!(data.contains(",12,12,0,,,,false,false\r\n")),
        }
    }
    f.ledger()
        .execute("UPDATE generation SET value=value+1", [])
        .unwrap();
    assert_eq!(
        save(statistics::Format::Json).unwrap_err(),
        statistics::Error::Stale
    );
    assert_eq!(fs::read_dir(&dir).unwrap().count(), 2);
}

#[path = "statistics_cleanup_tests.rs"]
mod cleanup;

#[test]
fn front_end_fixture_statistics_is_the_real_scanner_and_ledger_projection() {
    let f = Fixture::new();
    fill_sources(&f, NOW);
    f.log(
        "kimi/sessions/workspace/session/wire.jsonl",
        &[
            wire(NOW - 8 * 86_400_000),
            wire(NOW - 2 * 86_400_000),
            wire(NOW),
        ],
    );
    let attr = Attribution {
        cli: CliCredentials {
            kimi_user_id: Some("local-only".into()),
            ..Default::default()
        },
        kimi_accounts: vec![(
            "fixture-owner".into(),
            AccountCreds {
                user_id: Some("local-only".into()),
                ..Default::default()
            },
        )],
        ..Default::default()
    };
    let view = engine::scan_full(
        &[(f.root.join("kimi/sessions"), attr)],
        &HarnessInput {
            claude_dir: Some(f.root.join("claude")),
            codex_dir: Some(f.root.join("codex")),
            zcode_dir: Some(f.root.join("zcode")),
            opencode_data_dirs: vec![f.root.join("oc")],
            ..Default::default()
        },
        &f.path,
        NOW,
        &Utc,
    );
    assert_eq!(view.for_account("fixture-owner").today_tokens, 20);
    f.ledger()
        .execute("UPDATE statistics_meta SET identity='contract-test'", [])
        .unwrap();
    let now = instant(NOW);
    let report = overview_at(&f.path, &Filter::default(), now).unwrap();
    assert_eq!(
        (report.current.tokens, report.previous.tokens),
        (Some(120), Some(20))
    );
    let kimi = report
        .page
        .calls
        .iter()
        .find(|c| c.source == "kimi")
        .unwrap();
    let filter = Filter {
        project: kimi.project.clone(),
        agent: kimi.agent.clone(),
        model: Some(kimi.model.clone()),
        source: Some(kimi.source.clone()),
        account: Some(kimi.account.clone()),
        ..Default::default()
    };
    let selected = overview_at(&f.path, &filter, now).unwrap();
    assert_eq!(selected.current.calls, 2);
    let empty = overview_at(
        &f.path,
        &Filter {
            agent: Some("unknown".into()),
            ..Default::default()
        },
        now,
    )
    .unwrap();
    assert_eq!(empty.current.calls, 0);
    let payload = json!({"overview":report,"filter":filter,"selected":selected,"empty":empty});
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../src/__fixtures__/statistics.json");
    if std::env::var_os("KIMICODEBAR_UPDATE_FIXTURES").is_some() {
        fs::write(
            &path,
            serde_json::to_string_pretty(&payload).unwrap() + "\n",
        )
        .unwrap();
    }
    let saved: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
    assert_eq!(saved, payload);
}

#[test]
fn v19_cursor_upgrade_enriches_surviving_calls_once_without_moving_owners() {
    let f = Fixture::new();
    fill_sources(&f, NOW);
    let scan = |owner: &str| {
        let attr = Attribution {
            cli: CliCredentials {
                kimi_user_id: Some("demo".into()),
                ..Default::default()
            },
            kimi_accounts: vec![(
                owner.to_owned(),
                AccountCreds {
                    user_id: Some("demo".into()),
                    ..Default::default()
                },
            )],
            ..Default::default()
        };
        engine::scan_full(
            &[(f.root.join("kimi/sessions"), attr)],
            &HarnessInput {
                claude_dir: Some(f.root.join("claude")),
                codex_dir: Some(f.root.join("codex")),
                zcode_dir: Some(f.root.join("zcode")),
                opencode_data_dirs: vec![f.root.join("oc")],
                ..Default::default()
            },
            &f.path,
            NOW,
            &Utc,
        )
    };
    assert_eq!(scan("first").for_account("first").today_tokens, 20);
    let mut state: Value = serde_json::from_slice(&fs::read(&f.path).unwrap()).unwrap();
    state["version"] = json!(19);
    fs::write(&f.path, serde_json::to_vec(&state).unwrap()).unwrap();
    // Reconstruct the pre-extension database, including pre-extension
    // scanner evidence. This changes only a synthetic temporary copy.
    let db = f.ledger();
    db.execute_batch(
        "DROP INDEX usage_time;
        DROP INDEX usage_agent_time; DROP INDEX usage_source_time;
        DROP INDEX usage_model_time; DROP INDEX usage_project_time;
        DROP TABLE statistics_coverage; DROP TABLE statistics_gaps; DROP TABLE statistics_meta;
        ALTER TABLE usage DROP COLUMN complete;
        ALTER TABLE usage DROP COLUMN project;
        ALTER TABLE usage DROP COLUMN project_name;
        ALTER TABLE usage DROP COLUMN agent;
        ALTER TABLE usage DROP COLUMN raw_input;
        ALTER TABLE usage DROP COLUMN cache_write;
        ALTER TABLE usage DROP COLUMN reasoning;",
    )
    .unwrap();
    fn old_shape(value: &mut Value) {
        if let Some(object) = value.as_object_mut() {
            for key in ["details", "enriched", "known", "erased_time"] {
                object.remove(key);
            }
            for child in object.values_mut() {
                old_shape(child);
            }
        } else if let Some(array) = value.as_array_mut() {
            for child in array {
                old_shape(child);
            }
        }
    }
    let records = db
        .prepare("SELECT kind,id,data FROM identity_evidence")
        .unwrap()
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })
        .unwrap()
        .collect::<rusqlite::Result<Vec<_>>>()
        .unwrap();
    for (kind, id, json) in records {
        let mut row: Value = serde_json::from_str(&json).unwrap();
        old_shape(&mut row);
        db.execute(
            "UPDATE identity_evidence SET data=?3 WHERE kind=?1 AND id=?2",
            params![kind, id, row.to_string()],
        )
        .unwrap();
    }
    drop(db);
    // One older file has been rotated away. Its call must survive as-is.
    fs::remove_file(f.root.join("codex/sessions/test.jsonl")).unwrap();
    for _ in 0..2 {
        let view = scan("second");
        assert_eq!(view.for_account("first").today_tokens, 20);
        assert_eq!(view.for_account("second").today_tokens, 0);
        let report = overview_at(&f.path, &Filter::default(), instant(NOW)).unwrap();
        assert_eq!(report.current.calls, 5);
        assert_eq!(report.current.tokens, Some(100));
        for row in &report.page.calls {
            if row.source == "codex" {
                assert!(row.agent.is_none() && row.project.is_none());
                assert_eq!(
                    (row.input, row.output, row.cache_read),
                    (Some(18), Some(2), Some(7))
                );
            } else {
                assert!(
                    row.project.is_some() && row.agent.is_some(),
                    "{}",
                    row.source
                );
                assert_eq!(row.cache_write, Some(1), "{}", row.source);
            }
        }
        assert_eq!(load_state(&f.path).version, STATE_VERSION);
    }
}

#[test]
fn matched_zcode_mirror_can_fill_but_never_double_or_permanently_pin_missing_fields() {
    let f = Fixture::new();
    let z = f.zdb();
    insert_z(&z, NOW);
    z.execute(
        "UPDATE model_usage SET cache_write_input_tokens=NULL,agent_id=NULL,project_id=NULL",
        [],
    )
    .unwrap();
    let mut json = rollout(NOW);
    json["cwd"] = json!("/work/safe");
    json["agentId"] = json!("worker-id");
    f.log("zcode/cli/rollout/model-io-s.jsonl", &[json]);
    let read = || {
        f.scan(NOW);
        overview_at(&f.path, &Filter::default(), instant(NOW)).unwrap()
    };
    for _ in 0..2 {
        let r = read();
        assert_eq!((r.current.calls, r.current.tokens), (1, Some(20)));
        assert_eq!(r.current.parts.cache_write.tokens, Some(1));
        assert_eq!(r.page.calls[0].project_name.as_deref(), Some("safe"));
        assert_eq!(
            r.page.calls[0].agent,
            dimensions::agent_id("zcode", "worker-id")
        );
    }
    z.execute("UPDATE model_usage SET model_id='new-model'", [])
        .unwrap();
    let split = read();
    assert_eq!((split.current.calls, split.current.tokens), (2, Some(40)));
    let revised = split
        .page
        .calls
        .iter()
        .find(|c| c.model == "new-model")
        .unwrap();
    assert_eq!(
        (
            revised.project.as_ref(),
            revised.agent.as_ref(),
            revised.cache_write
        ),
        (None, None, None)
    );
    z.execute("UPDATE model_usage SET model_id='m'", [])
        .unwrap();
    let merged = read();
    assert_eq!((merged.current.calls, merged.current.tokens), (1, Some(20)));
    assert_eq!(merged.current.parts.cache_write.tokens, Some(1));
}

#[test]
fn sensitive_labels_never_reach_the_ledger_or_derived_scan_cache() {
    let f = Fixture::new();
    let unsafe_value = "sk-sensitive-synthetic";
    let mut line = wire(NOW);
    line["model"] = json!(unsafe_value);
    line["cwd"] = json!(format!("C:/PRIVATE_PATH/{unsafe_value}"));
    f.log("kimi/sessions/workspace/session/wire.jsonl", &[line]);
    f.log("codex/sessions/session.jsonl",&[
        json!({"type":"session_meta","payload":{"id":unsafe_value,"cwd":"/PRIVATE_PATH/project"}}),
        json!({"type":"turn_context","payload":{"model":unsafe_value}}),
        json!({"type":"event_msg","timestamp":timestamp(NOW),"payload":{"type":"token_count",
            "info":{"last_token_usage":{"input_tokens":12,"output_tokens":4}}}})
    ]);
    f.scan(NOW);
    let r = overview_at(&f.path, &Filter::default(), instant(NOW)).unwrap();
    assert_eq!(r.current.tokens, Some(36));
    assert_eq!(r.facets.model.entries.len(), 1);
    assert_eq!(r.facets.model.entries[0].value, "unknown");
    for file in [history::path_for(&f.path), f.path.clone()] {
        let bytes = fs::read(file).unwrap();
        for needle in [unsafe_value, "PRIVATE_PATH", "private-dialog"] {
            assert!(!bytes.windows(needle.len()).any(|s| s == needle.as_bytes()));
        }
    }
}

#[test]
fn exports_defend_against_malformed_legacy_labels_in_both_formats() {
    let f = Fixture::new();
    f.ledger()
        .execute(
            "INSERT INTO usage(source,id,account,time,day,model,tokens,rate_input,rate_cache,
        project,project_name,agent) VALUES('kimi','row','D:/leaked/customer',?1,'2027-01-15',
        'sk-danger',5,0,0,'C:/private/project','=FORMULA()','@danger')",
            [NOW],
        )
        .unwrap();
    let filter = Filter::default();
    let r = overview_at(&f.path, &filter, instant(NOW)).unwrap();
    for format in [statistics::Format::Csv, statistics::Format::Json] {
        let saved =
            statistics::export_at(&f.path, &filter, &r.snapshot, format, instant(NOW)).unwrap();
        let file = fs::read_to_string(f.root.join("exports").join(saved.file)).unwrap();
        assert_eq!(saved.calls, 1);
        for marker in [
            "leaked", "customer", "private", "danger", "FORMULA", "D:/", "C:/",
        ] {
            assert!(!file.contains(marker), "{marker}");
        }
    }
}

#[test]
fn per_call_and_aggregated_values_do_not_round_in_javascript() {
    let f = Fixture::new();
    let filter = Filter::default();
    for (index, n) in [9_007_199_254_740_991_i64, 1].into_iter().enumerate() {
        f.ledger()
            .execute(
                "INSERT INTO usage(source,id,account,time,day,model,tokens,rate_input,rate_cache)
            VALUES('kimi',?1,'a',?2,'2027-01-15','m',?3,0,0)",
                params![index as u32, NOW, n],
            )
            .unwrap();
        let result = overview_at(&f.path, &filter, instant(NOW));
        if index == 0 {
            assert_eq!(result.unwrap().current.tokens, Some(n as u64));
        } else {
            assert_eq!(result.unwrap_err(), statistics::Error::TooLarge);
        }
    }
    f.ledger()
        .execute("UPDATE usage SET tokens=9007199254740992", [])
        .unwrap();
    assert_eq!(
        overview_at(&f.path, &filter, instant(NOW)).unwrap_err(),
        statistics::Error::TooLarge
    );
}
