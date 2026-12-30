//! Exercise the actual reader, SQL paging and both file writers with a
//! synthetic ledger. No dependency on the local independent acceptance probe.
use super::*;
use crate::local_usage::{kinds, LocalSourceHealth, SourceState};
use chrono::Utc;
use rusqlite::params;
use serde_json::{json, Value};
use std::{fs, path::PathBuf, time::Instant};

const LEGACY: &str = "model-verylongsyntheticname12345678901234567890";
const SECONDARY: &str = "__secondary__";

fn at() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2027, 1, 15, 0, 5, 0).unwrap()
}

fn model(name: &str) -> Filter {
    Filter {
        model: Some(name.to_owned()),
        ..Default::default()
    }
}

struct Ledger(PathBuf);

impl Ledger {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!("kcb-dimensions-{}", uuid::Uuid::new_v4()));
        fs::create_dir(&root).unwrap();
        Self(root.join("scan-state.json"))
    }

    fn db(&self) -> Connection {
        history::open(&self.0).unwrap()
    }

    fn report(&self, filter: &Filter) -> Overview {
        overview_at(&self.0, filter, at()).unwrap()
    }

    fn open<'a>(&self, filter: &'a Filter, report: &Overview) -> Read<'a> {
        Read::new(&self.0, filter, at(), Some(&report.snapshot)).unwrap()
    }

    fn seed_models(&self, names: &[&str]) {
        let db = self.db();
        for (i, name) in names.iter().enumerate() {
            db.execute(
                "INSERT INTO usage(source,id,account,time,day,model,tokens,rate_input,rate_cache,complete)
                 VALUES('kimi',?1,'A',?2,'2027-01-15',?3,?1+1,0,0,1)",
                params![i as i64, at().timestamp_millis(), name],
            )
            .unwrap();
        }
    }

    fn observe(&self) {
        let mut db = self.db();
        let tx = db.transaction().unwrap();
        let mut ok = LocalSourceHealth::new(kinds::KIMI_CLI, 1, SourceState::Ok);
        ok.files = 1;
        coverage::observe(&tx, &at(), &[ok]).unwrap();
        tx.commit().unwrap();
    }

    // All test labels here are comma-free. Compare the ordered dimensions
    // and totals from real files with every call, including page boundaries.
    fn verify_files(&self, filter: &Filter, report: &Overview, calls: &[query::Call]) {
        for format in [Format::Csv, Format::Json] {
            let saved = export_at(&self.0, filter, &report.snapshot, format, at()).unwrap();
            let file = self.0.parent().unwrap().join("exports").join(saved.file);
            let data = fs::read_to_string(file).unwrap();
            assert!(!data.contains(LEGACY));
            assert_eq!(saved.calls, calls.len() as u64);
            let sum: u64 = match format {
                Format::Json => {
                    let rows: Value = serde_json::from_str(&data).unwrap();
                    assert_eq!(rows, json!(calls));
                    rows.as_array()
                        .unwrap()
                        .iter()
                        .map(|r| r["tokens"].as_u64().unwrap())
                        .sum()
                }
                Format::Csv => {
                    assert_eq!(data.lines().skip(1).count(), calls.len());
                    data.lines()
                        .skip(1)
                        .zip(calls)
                        .map(|(line, call)| {
                            let fields = line
                                .split(',')
                                .map(|s| s.trim_matches('"'))
                                .collect::<Vec<_>>();
                            assert_eq!(
                                &fields[1..7],
                                [
                                    call.source.as_str(),
                                    call.account.as_str(),
                                    call.project.as_deref().unwrap_or_default(),
                                    call.project_name.as_deref().unwrap_or_default(),
                                    call.agent.as_deref().unwrap_or_default(),
                                    call.model.as_str()
                                ]
                            );
                            let n = fields[7].parse::<u64>().unwrap();
                            assert_eq!(Some(n), call.tokens);
                            n
                        })
                        .sum()
                }
            };
            println!("export {format:?} {} {sum}", saved.calls);
            assert_eq!(Some(sum), report.current.tokens);
        }
    }
}

impl Drop for Ledger {
    fn drop(&mut self) {
        fs::remove_dir_all(self.0.parent().unwrap()).unwrap();
    }
}

#[test]
fn ranked_unknown_drills_into_exactly_the_same_calls_and_files() {
    let f = Ledger::new();
    f.seed_models(&[LEGACY, "unknown", "Unknown", "valid/Unknown", "other:tag"]);
    let all = f.report(&Filter::default());
    let bucket = all
        .facets
        .model
        .entries
        .iter()
        .find(|e| e.value == "unknown")
        .unwrap();
    let filter = model(&bucket.value);
    let found = f.report(&filter);
    println!(
        "unknown rank {:?}, filter {:?}, details {:?}",
        (bucket.calls, bucket.tokens),
        (found.current.calls, found.current.tokens),
        found
            .page
            .calls
            .iter()
            .map(|c| c.tokens)
            .collect::<Vec<_>>()
    );
    assert_eq!((bucket.calls, bucket.tokens), (2, Some(3)));
    assert_eq!((found.current.calls, found.current.tokens), (2, Some(3)));
    assert_eq!(found.page.calls.len(), 2);
    assert!(found.page.calls.iter().all(|c| c.model == "unknown"));
    f.verify_files(&filter, &found, &found.page.calls);
    for (name, n) in [("Unknown", 3), ("valid/Unknown", 4), ("other:tag", 5)] {
        let r = f.report(&model(name));
        assert_eq!((r.current.calls, r.current.tokens), (1, Some(n)));
        assert_eq!(r.page.calls[0].model, name);
    }
    // Read-time grouping must never rewrite the original identity or name.
    let original: String = f
        .db()
        .query_row("SELECT model FROM usage WHERE id='0'", [], |r| r.get(0))
        .unwrap();
    assert_eq!(original, LEGACY);
}

#[test]
fn unsafe_raw_model_is_not_a_second_query_key() {
    let f = Ledger::new();
    f.seed_models(&[LEGACY, "unknown", "k3"]);
    let result = f.report(&model(LEGACY));
    assert_eq!(result.current.calls, 0);
    assert!(!json!(result).to_string().contains(LEGACY));
}

#[test]
fn first_model_choices_never_return_the_legacy_name() {
    let f = Ledger::new();
    f.seed_models(&[LEGACY, "unknown", "known"]);
    let filter = Filter::default();
    let r = f.report(&filter);
    let choices = f.open(&filter, &r).choices(Dimension::Model, 0).unwrap();
    let leaked = choices.entries.iter().any(|e| e.value == LEGACY);
    println!("model list uses unnormalized legacy name: {leaked}");
    assert!(!leaked);
    assert_eq!(json!(choices), json!(r.facets.model));
}

#[test]
fn model_choices_normalize_before_sorting_and_limiting() {
    let f = Ledger::new();
    f.seed_models(&[LEGACY, "unknown"]);
    f.db()
        .execute(
            "WITH RECURSIVE seq(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM seq WHERE i<133)
         INSERT INTO usage(source,id,account,time,day,model,tokens,rate_input,rate_cache)
         SELECT 'kimi','n'||i,'A',?1,'2027-01-15',printf('m-%03d',i),10,0,0 FROM seq",
            [at().timestamp_millis()],
        )
        .unwrap();
    let filter = Filter::default();
    let r = f.report(&filter);
    let read = f.open(&filter, &r);
    let second = read.choices(Dimension::Model, 100).unwrap();
    let leaked = second.entries.iter().any(|e| e.value == LEGACY);
    println!("second page uses unnormalized legacy name: {leaked}");
    assert!(!leaked);
    assert_eq!(
        json!(read.choices(Dimension::Model, 0).unwrap()),
        json!(r.facets.model)
    );
    assert_eq!(r.facets.model.entries[99].value, "m-100");
    assert_eq!(second.entries[0].value, "m-101");
    assert_eq!(second.entries.len(), 34);
    assert!(!second.more);
    let last = second.entries.last().unwrap();
    assert_eq!(
        (last.value.as_str(), last.calls, last.tokens),
        ("unknown", 2, Some(3))
    );
    assert!(read
        .choices(Dimension::Model, u32::MAX)
        .unwrap()
        .entries
        .is_empty());
}

#[test]
fn indexed_legacy_unknown_100k() {
    let f = Ledger::new();
    let db = f.db();
    // As in the original benchmark, this cache is only for inserting the
    // fixture. All measured operations open their own production reader.
    db.pragma_update(None, "cache_size", -32768).unwrap();
    db.execute(
        "WITH RECURSIVE seq(i) AS (SELECT 0 UNION ALL SELECT i+1 FROM seq WHERE i<99999)
        INSERT INTO usage(source,id,account,time,day,model,tokens,rate_input,rate_cache,
                         project,project_name,agent,complete,session)
        SELECT CASE i%5 WHEN 0 THEN 'kimi' WHEN 1 THEN 'claude' WHEN 2 THEN 'codex'
                         WHEN 3 THEN 'opencode' ELSE 'zcode' END,
               printf('%064x',i),'a'||(i%4),?1-(i%90)*86400000,
               date(?1/1000-(i%90)*86400,'unixepoch'),
               CASE i%100 WHEN 0 THEN 'unknown' WHEN 1 THEN ?2 ELSE 'm-'||(i%113) END,
               20,0,0,printf('%064x',i%50),'demo','main',1,printf('%064x',i/10) FROM seq",
        params![at().timestamp_millis(), LEGACY],
    )
    .unwrap();
    let filter = Filter {
        days: 90,
        ..model("unknown")
    };
    let end = at().timestamp_millis() + 1;
    let sql = query::alias_sql(Dimension::Model);
    let range = [Some(end - 90 * 86_400_000), Some(end), None];
    let plan = db
        .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
        .unwrap()
        .query_map(range, |r| r.get::<_, String>(3))
        .unwrap()
        .collect::<rusqlite::Result<Vec<_>>>()
        .unwrap();
    println!("model aliases: {plan:?}");
    assert!(plan
        .iter()
        .any(|line| line.contains("SEARCH usage USING") && line.contains("usage_model_time")));
    {
        use rusqlite::StatementStatus;
        let mut stmt = db.prepare(&sql).unwrap();
        let names = stmt
            .query_map(range, |r| r.get::<_, String>(0))
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap();
        let scans = stmt.get_status(StatementStatus::FullscanStep);
        println!(
            "distinct={} fullscan_steps={scans} vm_steps={}",
            names.len(),
            stmt.get_status(StatementStatus::VmStep)
        );
        assert_eq!(names.len(), 115);
        assert_eq!(scans, 0);
        assert!(plan.iter().all(|line| !line.contains("SCAN usage")));
    }
    for paged in [false, true] {
        let days = if paged { 90 } else { 180 };
        let plan = plans(&db, &filter, end - days * 86_400_000, end, paged);
        println!("unknown paged={paged}: {plan:?}");
        assert!(plan.iter().all(|line| !line.contains("SCAN usage")));
        assert!(plan
            .iter()
            .any(|line| line.contains("SEARCH usage USING") && line.contains("time>")));
        if paged {
            assert!(plan.iter().any(|line| line.contains("PRIMARY KEY")));
        }
    }
    drop(db);
    let mut results = Vec::new();
    for run in 1..=3 {
        let start = Instant::now();
        let r = f.report(&filter);
        let overview = start.elapsed();
        let page = |offset| {
            let start = Instant::now();
            let p = page_at(&f.0, &filter, at(), &r.snapshot, offset).unwrap();
            let elapsed = start.elapsed();
            assert!(p
                .calls
                .iter()
                .all(|c| c.model == "unknown" && c.tokens == Some(20)));
            (elapsed, p.calls.len(), p.more)
        };
        let (second, a, more) = page(30);
        let (middle, b, next) = page(990);
        let (last, c, tail) = page(1980);
        println!("legacy run={run} calls={} tokens={:?} 90d={overview:?} page2={second:?} offset990={middle:?} offset1980={last:?} lengths={a}/{b}/{c}", r.current.calls, r.current.tokens);
        results.push((r.current.calls, r.current.tokens, a, more, b, next, c, tail));
    }
    for result in results {
        assert_eq!(result, (2000, Some(40000), 30, true, 30, true, 20, false));
    }
    // A same-size, same-timestamp control: change only the model spelling
    // on those exact 2,000 synthetic rows. Never reuse a stale snapshot.
    let db = f.db();
    assert_eq!(
        db.execute(
            "UPDATE usage SET model='ordinary' WHERE model IN ('unknown',?1)",
            [LEGACY]
        )
        .unwrap(),
        2000
    );
    db.execute("UPDATE generation SET value=value+1", [])
        .unwrap();
    drop(db);
    let known = Filter {
        days: 90,
        ..model("ordinary")
    };
    for run in 1..=3 {
        let start = Instant::now();
        let r = f.report(&known);
        let total = start.elapsed();
        assert_eq!((r.current.calls, r.current.tokens), (2000, Some(40000)));
        let start = Instant::now();
        let last = page_at(&f.0, &known, at(), &r.snapshot, 1980).unwrap();
        println!(
            "control run={run} calls=2000 tokens=40000 90d={total:?} offset1980={:?}",
            start.elapsed()
        );
        assert_eq!((last.calls.len(), last.more), (20, false));
    }
    // Exercise confirmed days, which trigger the attribution check omitted
    // by an empty coverage table. All 5 carriers are represented.
    f.db().execute(
        "INSERT INTO statistics_coverage(day,first_ms,last_ms,reliable,sources,midnight,topology)
         SELECT day,unixepoch(day)*1000,min(?1,unixepoch(day)*1000+86400000),1,31,
                unixepoch(day)*1000,'synthetic' FROM usage GROUP BY day", [at().timestamp_millis()]
    ).unwrap();
    let start = Instant::now();
    let r = f.report(&known);
    println!(
        "confirmed 90d={:?} covered_days={}",
        start.elapsed(),
        r.current.covered_days
    );
    assert_eq!(r.current.covered_days, 90);
    assert_eq!(r.current.tokens, Some(40000));
    let combined = Filter {
        project: Some(format!("{:064x}", 0)),
        agent: Some("main".into()),
        source: Some("kimi".into()),
        account: Some("a0".into()),
        ..known
    };
    let start = Instant::now();
    let r = f.report(&combined);
    println!(
        "confirmed five dimensions={:?} calls={} covered_days={}",
        start.elapsed(),
        r.current.calls,
        r.current.covered_days
    );
    assert_eq!(
        (r.current.calls, r.current.tokens, r.current.covered_days),
        (1000, Some(20000), 90)
    );
}

#[test]
fn historical_null_model_and_placeholder_share_one_key_after_v7_upgrade() {
    let f = Ledger::new();
    let db = Connection::open(history::path_for(&f.0)).unwrap();
    db.execute_batch(
        "CREATE TABLE usage(source TEXT,id TEXT,account TEXT,session TEXT,parent TEXT,time INTEGER,
          day TEXT,model TEXT,tokens INTEGER,input INTEGER,output INTEGER,cache INTEGER,
          rate_input INTEGER,rate_cache INTEGER,file_alias TEXT,workflow TEXT,copy_proof TEXT,
          PRIMARY KEY(source,id)) WITHOUT ROWID;
         CREATE TABLE generation(id INTEGER PRIMARY KEY,value INTEGER);
         INSERT INTO generation VALUES(1,42);
         PRAGMA user_version=7;",
    )
    .unwrap();
    for (i, name) in [None, Some(""), Some("unknown"), Some(LEGACY)]
        .iter()
        .enumerate()
    {
        db.execute(
            "INSERT INTO usage(source,id,account,time,day,model,tokens,rate_input,rate_cache)
             VALUES('kimi',?1,'A',?2,'2027-01-15',?3,1,0,0)",
            params![i as i64, at().timestamp_millis(), name],
        )
        .unwrap();
    }
    drop(db);
    let r = f.report(&Filter::default());
    assert_eq!(r.facets.model.entries.len(), 1);
    let filter = model("unknown");
    let result = f.report(&filter);
    assert_eq!((result.current.calls, result.current.tokens), (4, Some(4)));
    assert!(result.page.calls.iter().all(|c| c.model == "unknown"));
    f.verify_files(&filter, &result, &result.page.calls);
    let preserved: (i64, i64, i64) = f
        .db()
        .query_row(
            "SELECT (SELECT value FROM generation),sum(model IS NULL),sum(model=?1) FROM usage",
            [LEGACY],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap();
    assert_eq!(preserved, (42, 1, 1));
}

#[test]
fn secondary_role_requires_kimi_evidence_and_never_uses_current_configuration() {
    let f = Ledger::new();
    f.seed_models(&[SECONDARY, "unknown", "secondary", "unknown-v1"]);
    f.db()
        .execute(
            "INSERT INTO usage(source,id,account,time,day,model,tokens,rate_input,rate_cache)
         VALUES('claude','0','A',?1,'2027-01-15',?2,5,0,0)",
            params![at().timestamp_millis(), SECONDARY],
        )
        .unwrap();
    for (name, calls, tokens) in [
        (SECONDARY, 1, 1),
        ("unknown", 2, 7),
        ("secondary", 1, 3),
        ("unknown-v1", 1, 4),
    ] {
        let filter = model(name);
        let r = f.report(&filter);
        assert_eq!(
            (r.current.calls, r.current.tokens),
            (calls, Some(tokens)),
            "{name}"
        );
        assert!(r.page.calls.iter().all(|c| c.model == name));
        let choices = f.open(&filter, &r).choices(Dimension::Model, 0).unwrap();
        assert_eq!(json!(r.facets.model), json!(choices));
        f.verify_files(&filter, &r, &r.page.calls);
    }
}

#[test]
fn legacy_and_unresolved_models_cannot_certify_zero() {
    for raw in [LEGACY, SECONDARY, "unknown", "bad path"] {
        let f = Ledger::new();
        f.seed_models(&[raw]);
        f.observe();
        let r = f.report(&Filter {
            days: 1,
            ..model("unseen")
        });
        println!(
            "model coverage: {:?}, tokens={:?}",
            r.current.coverage, r.current.tokens
        );
        assert_eq!(r.current.calls, 0);
        assert_eq!(r.current.tokens, None);
        assert_eq!(json!(r.days[0].coverage), "partial");
    }
}

#[test]
fn ambiguity_must_intersect_the_whole_filter_before_invalidating_a_zero() {
    let f = Ledger::new();
    f.seed_models(&["unknown"]);
    f.observe();
    let mut filter = Filter {
        days: 1,
        account: Some("B".into()),
        ..model("regular")
    };
    let r = f.report(&filter);
    assert_eq!(
        r.current.tokens,
        Some(0),
        "a different, known owner rules this call out"
    );
    filter.account = Some("A".into());
    assert_eq!(f.report(&filter).current.tokens, None);
    f.db()
        .execute(
            "UPDATE usage SET account='unassigned', model='elsewhere'",
            [],
        )
        .unwrap();
    assert_eq!(f.report(&filter).current.tokens, Some(0));
    filter.model = Some("elsewhere".into());
    assert_eq!(f.report(&filter).current.tokens, None);
    filter.account = Some("unassigned".into());
    assert_eq!(f.report(&filter).current.tokens, Some(1));
}

#[test]
fn malformed_dimensions_are_private_and_each_public_key_can_be_selected() {
    let f = Ledger::new();
    let db = f.db();
    db.execute(
        "INSERT INTO usage(source,id,account,time,day,model,tokens,rate_input,rate_cache,project,project_name,agent)
         VALUES ('private/source','1','C:/private/owner',?1,'2027-01-15',?2,7,0,0,
                 'private/project','private/name','private/agent')",
        params![at().timestamp_millis(),LEGACY]
    ).unwrap();
    let filter = Filter::default();
    let all = f.report(&filter);
    let read = f.open(&filter, &all);
    for (kind, facet) in [
        (Dimension::Project, &all.facets.project),
        (Dimension::Agent, &all.facets.agent),
        (Dimension::Model, &all.facets.model),
        (Dimension::Account, &all.facets.account),
        (Dimension::Source, &all.facets.source),
    ] {
        let batch = read.choices(kind, 0).unwrap();
        assert!(!json!(batch).to_string().contains("private"), "{kind:?}");
        assert_eq!(json!(batch), json!(facet));
    }
    let wire = json!(all).to_string();
    assert!(!wire.contains("private") && !wire.contains(LEGACY));
    let call = &all.page.calls[0];
    assert_eq!(call.project, None);
    assert_eq!(call.project_name, None);
    assert_eq!(call.agent, None);
    assert_eq!(call.source, "unknown");
    assert_eq!(call.model, "unknown");
    assert_ne!(call.account, "unassigned");
    let selected = Filter {
        project: Some(all.facets.project.entries[0].value.clone()),
        agent: Some(all.facets.agent.entries[0].value.clone()),
        model: Some(call.model.clone()),
        account: Some(call.account.clone()),
        source: Some(call.source.clone()),
        ..Default::default()
    };
    let result = f.report(&selected);
    assert_eq!(result.page.calls, all.page.calls);
    f.verify_files(&selected, &result, &result.page.calls);
    // A literal identical to a generated pseudonym must not select that owner.
    db.execute(
        "INSERT INTO usage(source,id,account,time,day,model,tokens,rate_input,rate_cache)
         VALUES ('private/source','2',?1,?2,'2027-01-15',?3,9,0,0)",
        params![call.account, at().timestamp_millis(), LEGACY],
    )
    .unwrap();
    assert_eq!(f.report(&filter).facets.account.entries.len(), 2);
    assert_eq!(f.report(&selected).current.tokens, Some(7));
}

#[test]
fn consistent_tied_pages_and_files_for_five_legacy_dimensions() {
    let f = Ledger::new();
    let db = f.db();
    db.execute(
        "WITH RECURSIVE seq(i) AS (SELECT 0 UNION ALL SELECT i+1 FROM seq WHERE i<60)
         INSERT INTO usage(source,id,account,time,day,model,tokens,rate_input,rate_cache,project,agent)
         SELECT 'kimi',printf('%04d',i),'unassigned',?1,'2027-01-15',
                CASE i%2 WHEN 0 THEN ?2 ELSE 'unknown' END,i+1,0,0,
                CASE WHEN i%2=0 THEN 'unknown' END,CASE WHEN i%2=1 THEN 'unknown' END FROM seq",
        params![at().timestamp_millis(), LEGACY]
    ).unwrap();
    db.execute(
        "INSERT INTO usage(source,id,account,time,day,model,tokens,rate_input,rate_cache,project,agent)
         VALUES ('claude','0000','unassigned',?1,'2027-01-15',?2,100,0,0,NULL,NULL),
                ('kimi','owner','other',?1,'2027-01-15',?2,200,0,0,NULL,NULL),
                ('kimi','model','unassigned',?1,'2027-01-15','Unknown',300,0,0,NULL,NULL),
                ('kimi','agent','unassigned',?1,'2027-01-15',?2,400,0,0,NULL,'plan'),
                ('kimi','project','unassigned',?1,'2027-01-15',?2,500,0,0,printf('%064x',8),NULL),
                ('kimi','deleted','',?1,'2027-01-15',?2,600,0,0,NULL,NULL)",
        params![at().timestamp_millis(), LEGACY]
    ).unwrap();
    let filter = Filter {
        project: Some("unknown".into()),
        agent: Some("unknown".into()),
        account: Some("unassigned".into()),
        source: Some("kimi".into()),
        ..model("unknown")
    };
    let r = f.report(&filter);
    assert_eq!((r.current.calls, r.current.tokens), (61, Some(1891)));
    let read = f.open(&filter, &r);
    let mut calls = Vec::new();
    for (offset, len, more) in [
        (0, 30, true),
        (30, 30, true),
        (60, 1, false),
        (61, 0, false),
    ] {
        let page = read.page(offset).unwrap();
        assert_eq!((page.calls.len(), page.more), (len, more));
        calls.extend(page.calls);
    }
    assert_eq!(&calls[..30], r.page.calls);
    for (i, c) in calls.iter().enumerate() {
        assert_eq!(c.tokens, Some(i as u64 + 1));
        assert_eq!((&c.project, &c.agent), (&None, &None));
        assert_eq!(
            (c.source.as_str(), c.account.as_str(), c.model.as_str()),
            ("kimi", "unassigned", "unknown")
        );
    }
    println!(
        "tied legacy pages 30/30/1 calls={} tokens={:?}",
        r.current.calls, r.current.tokens
    );
    f.verify_files(&filter, &r, &calls);
    let mixed = Filter {
        source: None,
        ..filter
    };
    let mixed_report = f.report(&mixed);
    assert_eq!(mixed_report.current.tokens, Some(1991));
    assert_eq!(mixed_report.page.calls[0].source, "claude");
    assert_eq!(mixed_report.page.calls[1].source, "kimi");
}

#[test]
fn equally_ranked_distinct_keys_and_same_project_names_survive_option_boundaries() {
    let f = Ledger::new();
    f.db().execute(
        "WITH RECURSIVE seq(i) AS (SELECT 0 UNION ALL SELECT i+1 FROM seq WHERE i<204)
         INSERT INTO usage(source,id,account,time,day,model,tokens,rate_input,rate_cache,project,project_name,agent)
         SELECT CASE i%5 WHEN 0 THEN 'kimi' WHEN 1 THEN 'claude' WHEN 2 THEN 'codex'
                          WHEN 3 THEN 'opencode' ELSE 'zcode' END,
                i,printf('owner-%04d',i),?1,'2027-01-15',printf('model-%04d',i),1,0,0,
                printf('%064x',i),'demo',printf('agent-%04d',i) FROM seq",
        [at().timestamp_millis()]
    ).unwrap();
    let filter = Filter::default();
    let all = f.report(&filter);
    let read = f.open(&filter, &all);
    for (kind, facet) in [
        (Dimension::Project, &all.facets.project),
        (Dimension::Agent, &all.facets.agent),
        (Dimension::Account, &all.facets.account),
        (Dimension::Model, &all.facets.model),
    ] {
        let mut keys = Vec::new();
        for (offset, n, more) in [(0, 100, true), (100, 100, true), (200, 5, false)] {
            let batch = read.choices(kind, offset).unwrap();
            assert_eq!((batch.entries.len(), batch.more), (n, more));
            if offset == 0 {
                assert_eq!(json!(batch), json!(facet));
            }
            for row in batch.entries {
                if matches!(kind, Dimension::Project) {
                    assert_eq!(row.name.as_deref(), Some("demo"));
                }
                keys.push(row.value);
            }
        }
        assert!(keys.windows(2).all(|w| w[0] < w[1]));
    }
    assert_eq!(all.facets.source.entries.len(), 5);
    for entry in &all.facets.source.entries {
        let by_source = f.report(&Filter {
            source: Some(entry.value.clone()),
            ..Default::default()
        });
        assert_eq!((entry.calls, entry.tokens), (41, Some(41)));
        assert_eq!(by_source.current.calls, entry.calls);
    }
    for i in [0, 99, 100, 199, 200, 204] {
        let r = f.report(&Filter {
            project: Some(format!("{i:064x}")),
            ..Default::default()
        });
        assert_eq!(r.current.calls, 1);
        assert_eq!(r.page.calls[0].account, format!("owner-{i:04}"));
    }
}

#[test]
fn many_distinct_legacy_aliases_cannot_truncate_the_unknown_group() {
    let f = Ledger::new();
    f.db()
        .execute(
            "WITH RECURSIVE seq(i) AS (SELECT 0 UNION ALL SELECT i+1 FROM seq WHERE i<1099)
         INSERT INTO usage(source,id,account,time,day,model,tokens,rate_input,rate_cache)
         SELECT 'kimi',printf('%04d',i),'A',?1,'2027-01-15',
                CASE WHEN i%10=0 THEN 'legal' ELSE printf('sk-synthetic-%04d',i) END,
                i+1,0,0 FROM seq",
            [at().timestamp_millis()],
        )
        .unwrap();
    let filter = model("unknown");
    let r = f.report(&filter);
    assert_eq!(r.current.calls, 990);
    let read = f.open(&filter, &r);
    let last = read.page(960).unwrap();
    assert_eq!(last.calls.len(), 30);
    assert!(!last.more);
    assert_eq!(last.calls.last().unwrap().tokens, Some(1100));
    assert!(last.calls.iter().all(|c| c.model == "unknown"));
    let choices = read.choices(Dimension::Model, 0).unwrap();
    assert_eq!(json!(choices), json!(r.facets.model));
    assert_eq!(choices.entries[0].calls, 990);
    let mut calls = Vec::new();
    for offset in (0..990).step_by(30) {
        let batch = read.page(offset).unwrap();
        assert_eq!(batch.more, offset < 960);
        calls.extend(batch.calls);
    }
    let expected: Vec<_> = (0..1100).filter(|i| i % 10 != 0).map(|n| n + 1).collect();
    assert_eq!(
        calls.iter().filter_map(|c| c.tokens).collect::<Vec<_>>(),
        expected
    );
    assert!(calls.iter().all(|c| c.model == "unknown"));
    f.verify_files(&filter, &r, &calls);
}

#[test]
fn an_invalid_text_cell_is_reported_without_displaying_its_bytes() {
    let f = Ledger::new();
    f.db()
        .execute(
            "INSERT INTO usage(source,id,account,time,day,model,tokens,rate_input,rate_cache)
         VALUES('kimi','x','A',?1,'2027-01-15',CAST(x'ff'||'private' AS TEXT),11,0,0)",
            [at().timestamp_millis()],
        )
        .unwrap();
    let err = overview_at(&f.0, &Filter::default(), at()).unwrap_err();
    assert_eq!(json!(err), "unavailable");
}

fn clear_today(f: &Ledger) {
    let scope = Scope {
        from: Some(at().date_naive()),
        through: at().date_naive(),
        account: None,
        all_accounts: true,
    };
    let preview = retention::preview_at(&f.0, &scope, at()).unwrap();
    assert_eq!(
        retention::apply_at(&f.0, &scope, &preview.token, at()).unwrap(),
        1
    );
}

#[test]
fn deleting_ambiguous_owners_or_sources_does_not_turn_unknown_consumption_into_zero() {
    for (owner, source) in [
        ("unassigned", "kimi"),
        ("unknown", "kimi"),
        ("A", "lost/source"),
    ] {
        let f = Ledger::new();
        f.seed_models(&["m"]);
        f.db()
            .execute(
                "UPDATE usage SET account=?1,source=?2",
                params![owner, source],
            )
            .unwrap();
        f.observe();
        let filter = Filter {
            days: 1,
            account: Some("A".into()),
            source: Some("kimi".into()),
            ..Default::default()
        };
        assert_eq!(f.report(&filter).current.tokens, None);
        clear_today(&f);
        let after = f.report(&filter);
        println!(
            "ambiguous attribution after cleanup: {:?}, {:?}",
            after.current.coverage, after.current.tokens
        );
        assert_eq!(after.current.tokens, None);
        assert_eq!(json!(after.current.coverage), "partial");
    }
}

#[test]
fn masked_owner_still_matches_its_own_cleanup_gap() {
    let f = Ledger::new();
    f.seed_models(&["m"]);
    f.db()
        .execute("UPDATE usage SET account='C:/private/account'", [])
        .unwrap();
    f.observe();
    let id = f.report(&Filter::default()).page.calls[0].account.clone();
    assert!(!id.contains("private"));
    let filter = Filter {
        days: 1,
        account: Some(id),
        ..Default::default()
    };
    assert_eq!(f.report(&filter).current.tokens, Some(1));
    clear_today(&f);
    assert_eq!(f.report(&filter).current.tokens, None);
    let unrelated = Filter {
        account: Some("B".into()),
        ..filter
    };
    assert_eq!(f.report(&unrelated).current.tokens, Some(0));
}

#[test]
fn an_empty_alias_set_with_a_concrete_project_is_a_valid_empty_page() {
    let f = Ledger::new();
    f.seed_models(&["known"]);
    let project = "a".repeat(64);
    f.db()
        .execute("UPDATE usage SET project=?1", [&project])
        .unwrap();
    for key in ["unknown", "private value"] {
        let filter = Filter {
            project: Some(project.clone()),
            ..model(key)
        };
        let report = f.report(&filter);
        assert_eq!(report.current.calls, 0);
        let read = f.open(&filter, &report);
        assert!(read.page(30).unwrap().calls.is_empty());
        assert!(read
            .choices(Dimension::Model, 0)
            .unwrap()
            .entries
            .is_empty());
        let plan = plans(&f.db(), &filter, 0, at().timestamp_millis() + 1, true);
        assert!(plan.iter().any(|line| line.contains("usage_project_time")));
    }
}

#[test]
fn aliases_stay_within_the_snapshot_and_do_not_cross_a_period_boundary() {
    let f = Ledger::new();
    f.seed_models(&[LEGACY, "unknown", "vendor/legit-3.1:fast", "sk-synthetic"]);
    let now = at().timestamp_millis();
    let db = f.db();
    db.execute(
        "UPDATE usage SET time=?1-86400000,day='2027-01-14' WHERE id='1'",
        [now],
    )
    .unwrap();
    db.execute("UPDATE usage SET time=?1+1 WHERE id='3'", [now])
        .unwrap();
    let filter = Filter {
        days: 1,
        ..model("unknown")
    };
    let r = f.report(&filter);
    assert_eq!((r.current.calls, r.current.tokens), (1, Some(1)));
    assert_eq!((r.previous.calls, r.previous.tokens), (1, Some(2)));
    let read = f.open(&filter, &r);
    let mut writer = f.db();
    writer.busy_timeout(std::time::Duration::ZERO).unwrap();
    let tx = writer.transaction().unwrap();
    tx.execute("UPDATE usage SET model='current' WHERE id='0'", [])
        .unwrap();
    tx.execute("UPDATE generation SET value=value+1", [])
        .unwrap();
    tx.commit().unwrap();
    assert_eq!(read.page(0).unwrap().calls, r.page.calls);
    assert_eq!(
        json!(read.choices(Dimension::Model, 0).unwrap()),
        json!(r.facets.model)
    );
    assert_eq!(
        page_at(&f.0, &filter, at(), &r.snapshot, 0).unwrap_err(),
        Error::Stale
    );
    for format in [Format::Json, Format::Csv] {
        assert_eq!(
            export_at(&f.0, &filter, &r.snapshot, format, at()).unwrap_err(),
            Error::Stale
        );
    }
    assert_eq!(f.report(&filter).current.calls, 0);
    assert!(!f.0.parent().unwrap().join("exports").exists());
}

#[test]
fn alias_weights_move_across_the_first_hundred_without_exposing_raw_labels() {
    let f = Ledger::new();
    f.db()
        .execute(
            "WITH RECURSIVE seq(i) AS (SELECT 0 UNION ALL SELECT i+1 FROM seq WHERE i<100)
         INSERT INTO usage(source,id,account,time,day,model,tokens,rate_input,rate_cache,
                           project,project_name,agent)
         SELECT 'kimi',printf('n-%03d',i),'owner',?1,'2027-01-15',printf('valid-%03d',i),
                3,0,0,printf('%064x',i),CASE WHEN i=100 THEN 'sk-hidden' ELSE 'demo' END,
                printf('worker-%03d',i)
         FROM seq",
            [at().timestamp_millis()],
        )
        .unwrap();
    let db = f.db();
    for (i, raw) in ["sk-hidden", "bad/path/name", "key:sk-hidden", LEGACY]
        .iter()
        .enumerate()
    {
        db.execute("INSERT INTO usage(source,id,account,time,day,model,tokens,rate_input,rate_cache,
                     project,project_name,agent)
                    VALUES ('kimi',?1,'owner',?2,'2027-01-15',?3,1,0,0,'unknown','sk-hidden','sk-hidden')",
                    params![format!("z-{i}"), at().timestamp_millis(),raw]).unwrap();
    }
    let filter = Filter::default();
    let r = f.report(&filter);
    let read = f.open(&filter, &r);
    for kind in [Dimension::Project, Dimension::Agent, Dimension::Model] {
        let top = read.choices(kind, 0).unwrap();
        let next = read.choices(kind, 100).unwrap();
        assert_eq!((top.entries.len(), next.entries.len()), (100, 2));
        assert_eq!(
            (top.entries[0].value.as_str(), top.entries[0].tokens),
            ("unknown", Some(4))
        );
        assert!(!next.more);
        assert!(!next.entries.iter().any(|e| e.value == "unknown"));
        for payload in [json!(top), json!(next), json!(read.page(90).unwrap())] {
            let data = payload.to_string();
            for secret in ["sk-hidden", "bad/path/name", LEGACY] {
                assert!(!data.contains(secret));
            }
        }
    }
    let by_model = f.report(&model("unknown"));
    assert_eq!(
        (by_model.current.calls, by_model.current.tokens),
        (4, Some(4))
    );
}

#[test]
fn ranked_zero_requires_the_same_evidence_as_its_drilldown() {
    let f = Ledger::new();
    f.seed_models(&["m", LEGACY]);
    f.db()
        .execute("UPDATE usage SET tokens=0 WHERE model='m'", [])
        .unwrap();
    let filter = Filter {
        days: 1,
        ..Default::default()
    };
    let inspect = || {
        let r = f.report(&filter);
        let facet = r
            .facets
            .model
            .entries
            .iter()
            .find(|e| e.value == "m")
            .unwrap();
        let batch = f.open(&filter, &r).choices(Dimension::Model, 0).unwrap();
        let choice = batch.entries.iter().find(|e| e.value == "m").unwrap();
        let selected = f.report(&Filter {
            days: 1,
            ..model("m")
        });
        // The individual call really reports zero, even if the period
        // cannot be certified because a different call is unidentified.
        assert_eq!(selected.page.calls[0].tokens, Some(0));
        (facet.tokens, choice.tokens, selected.current.tokens)
    };
    let missing = inspect();
    f.observe();
    let uncertain = inspect();
    f.db()
        .execute("UPDATE usage SET model='other' WHERE model=?1", [LEGACY])
        .unwrap();
    let confirmed = inspect();
    println!("zero (rank, choices, drill): missing={missing:?} ambiguous={uncertain:?} confirmed={confirmed:?}");
    assert_eq!(missing, (None, None, None));
    assert_eq!(uncertain, (None, None, None));
    assert_eq!(confirmed, (Some(0), Some(0), Some(0)));
}

#[test]
fn zero_facets_honor_other_filters_source_masks_and_owner_gaps() {
    let f = Ledger::new();
    f.observe();
    let db = f.db();
    db.execute(
        "INSERT INTO usage(source,id,account,time,day,model,agent,tokens,rate_input,rate_cache,complete)
         VALUES ('kimi','x','A',?1,'2027-01-15','x','main',0,0,0,1),
                ('kimi','y','A',?1,'2027-01-15','y','main',0,0,0,1),
                ('kimi','z','unassigned',?1,'2027-01-15','y','main',6,0,0,1),
                ('kimi','bx','B',?1,'2027-01-15','x','main',0,0,0,1),
                ('codex','c','C',?1,'2027-01-15','codex-only','main',0,0,0,1),
                ('kimi','a','B',?1,'2027-01-15','mixed','main',0,0,0,1),
                ('kimi','b','B',?1,'2027-01-15','mixed','main',0,0,0,NULL)",
        [at().timestamp_millis()]
    ).unwrap();
    let filter = Filter {
        account: Some("A".into()),
        days: 1,
        ..Default::default()
    };
    let r = f.report(&filter);
    let find = |group: &Choices, key: &str| {
        group
            .entries
            .iter()
            .find(|e| e.value == key)
            .unwrap()
            .tokens
    };
    // An unassigned call in y can block y's zero, but not x's.
    assert_eq!(find(&r.facets.model, "x"), Some(0));
    assert_eq!(find(&r.facets.model, "y"), None);
    for entry in &r.facets.model.entries {
        let drill = Filter {
            model: Some(entry.value.clone()),
            ..filter.clone()
        };
        assert_eq!(f.report(&drill).current.tokens, entry.tokens);
    }
    let unfiltered = Filter {
        days: 1,
        ..Default::default()
    };
    let r = f.report(&unfiltered);
    assert_eq!(find(&r.facets.source, "codex"), None);
    assert_eq!(find(&r.facets.model, "mixed"), None);
    for (owner, key) in [("A", "x"), ("B", "x")] {
        let selected = Filter {
            days: 1,
            account: Some(owner.into()),
            ..model(key)
        };
        assert_eq!(f.report(&selected).current.tokens, Some(0));
    }
    // Narrowing to a different known owner can restore reliable coverage.
    db.execute(
        "INSERT INTO statistics_gaps VALUES(?1,?2,?3,'kimi')",
        params![
            at().timestamp_millis() - 1,
            at().timestamp_millis() + 1,
            history::fingerprint("B")
        ],
    )
    .unwrap();
    let x = Filter {
        days: 1,
        ..model("x")
    };
    let r = f.report(&x);
    assert_eq!(r.current.tokens, None);
    assert_eq!(find(&r.facets.account, "A"), Some(0));
    assert_eq!(find(&r.facets.account, "B"), None);
    for entry in &r.facets.account.entries {
        let drill = Filter {
            account: Some(entry.value.clone()),
            ..x.clone()
        };
        assert_eq!(f.report(&drill).current.tokens, entry.tokens);
    }
}

#[test]
fn a_scan_only_change_cannot_reorder_zero_options_in_an_older_snapshot() {
    let f = Ledger::new();
    f.observe();
    f.db()
        .execute(
            "WITH RECURSIVE s(i) AS (SELECT 0 UNION ALL SELECT i+1 FROM s WHERE i<100)
         INSERT INTO usage(source,id,account,time,day,model,tokens,rate_input,rate_cache,complete)
         SELECT 'kimi',i,'A',?1,'2027-01-15',printf('m%03d',i),0,0,0,
                CASE WHEN i>0 THEN 1 END FROM s",
            [at().timestamp_millis()],
        )
        .unwrap();
    let filter = Filter {
        days: 1,
        ..Default::default()
    };
    let before = f.report(&filter);
    let stable = f.open(&filter, &before);
    let old = stable.choices(Dimension::Model, 100).unwrap();
    assert_eq!(old.entries[0].value, "m000");
    let later = at() + chrono::Duration::minutes(1);
    let mut db = f.db();
    let mut ok = LocalSourceHealth::new(kinds::KIMI_CLI, 1, SourceState::Ok);
    ok.files = 1;
    let tx = db.transaction().unwrap();
    coverage::observe(&tx, &later, &[ok]).unwrap();
    tx.commit().unwrap();
    let fresh = Read::new(&f.0, &filter, later, Some(&before.snapshot))
        .and_then(|read| read.choices(Dimension::Model, 100));
    assert_eq!(
        json!(stable.choices(Dimension::Model, 100).unwrap()),
        json!(old)
    );
    if let Ok(page) = &fresh {
        println!(
            "changed coverage previously {:?}, reloaded {:?}",
            old.entries[0].value, page.entries[0].value
        );
    }
    assert_eq!(fresh.unwrap_err(), Error::Stale);
}

#[test]
fn grouped_zero_validation_does_not_query_coverage_for_every_owner() {
    let f = Ledger::new();
    f.observe();
    let db = f.db();
    db.execute(
        "WITH RECURSIVE s(i) AS (SELECT 0 UNION ALL SELECT i+1 FROM s WHERE i<204)
         INSERT INTO usage(source,id,account,time,day,model,tokens,rate_input,rate_cache,complete)
         SELECT 'kimi',i,printf('owner-%03d',i),?1,'2027-01-15','m',0,0,0,1 FROM s",
        [at().timestamp_millis()],
    )
    .unwrap();
    let now = at().timestamp_millis();
    db.execute(
        "INSERT INTO statistics_gaps VALUES(?1,?2,?3,'kimi')",
        params![now - 1, now + 1, history::fingerprint("owner-001")],
    )
    .unwrap();
    let filter = Filter {
        days: 1,
        ..Default::default()
    };
    let count = || coverage::COVERAGE_READS.with(|reads| reads.get());
    let before = count();
    let r = f.report(&filter);
    let overview_reads = count() - before;
    let read = f.open(&filter, &r);
    let before = count();
    let last = read.choices(Dimension::Account, 200).unwrap();
    let choice_reads = count() - before;
    println!("205 owners: overview coverage loads={overview_reads}, choices coverage loads={choice_reads}");
    assert_eq!(last.entries.len(), 5);
    assert_eq!(last.entries[4].value, "owner-001");
    assert_eq!(last.entries[4].tokens, None);
    assert!(last.entries[..4].iter().all(|e| e.tokens == Some(0)));
    assert_eq!((overview_reads, choice_reads), (1, 1));
}

#[test]
fn invalid_gap_intervals_return_a_generic_error_without_panicking() {
    let f = Ledger::new();
    f.observe();
    let now = at().timestamp_millis();
    f.db()
        .execute(
            "INSERT INTO statistics_gaps VALUES(?1,?2,'private-owner','kimi')",
            [now, now - 2 * 86_400_000],
        )
        .unwrap();
    let result = overview_at(&f.0, &Filter::default(), at());
    assert_eq!(json!(result.unwrap_err()), "unavailable");
}

#[test]
fn out_of_range_scan_timestamps_cannot_prove_zero_or_overflow() {
    let f = Ledger::new();
    f.observe();
    f.db()
        .execute("UPDATE statistics_coverage SET last_ms=?1", [i64::MIN])
        .unwrap();
    let r = f.report(&Filter {
        days: 1,
        ..Default::default()
    });
    assert_eq!(r.current.tokens, None);
    assert_eq!(r.days[0].last_scan_ms, None);
    assert_eq!(json!(r.days[0].coverage), "partial");
}

#[test]
fn paged_aliases_merge_index_ranges_with_stable_ties_across_sources() {
    let f = Ledger::new();
    let db = f.db();
    db.execute(
        "WITH RECURSIVE seq(i) AS (SELECT 0 UNION ALL SELECT i+1 FROM seq WHERE i<119)
         INSERT INTO usage(source,id,account,time,day,model,tokens,rate_input,rate_cache,complete)
         SELECT CASE i%2 WHEN 0 THEN 'kimi' ELSE 'claude' END,printf('%03d',i),'A',?1,
                '2027-01-15',CASE i%3 WHEN 0 THEN 'unknown' WHEN 1 THEN ?2 ELSE ?3 END,i+1,0,0,1 FROM seq",
        params![at().timestamp_millis(),LEGACY,SECONDARY]).unwrap();
    let filter = model("unknown");
    let r = f.report(&filter);
    let read = f.open(&filter, &r);
    let mut calls = Vec::new();
    for n in [0, 30, 60, 90] {
        let page = read.page(n).unwrap();
        assert_eq!(page.more, n != 90);
        calls.extend(page.calls);
    }
    assert_eq!(&calls[..30], r.page.calls);
    let expected: Vec<u64> = (0..120)
        .filter(|i| i % 2 == 1)
        .chain((0..120).filter(|i| i % 2 == 0 && i % 3 != 2))
        .map(|i| i + 1)
        .collect();
    assert_eq!(
        calls.iter().filter_map(|c| c.tokens).collect::<Vec<_>>(),
        expected
    );
    assert_eq!(r.current.calls, 100);
    assert!(calls.iter().all(|c| c.model == "unknown"));
    let plan = plans(&db, &filter, 0, at().timestamp_millis() + 1, true);
    println!("mixed model page plan: {plan:?}");
    assert!(plan.iter().any(|p| p.contains("MERGE (UNION ALL)")));
    assert!(plan.iter().all(|p| !p.contains("SCAN usage")));
    assert_eq!(
        plan.iter()
            .filter(|p| p.contains("usage_model_time"))
            .count(),
        3
    );
    assert!(plan.iter().any(|p| p.contains("PRIMARY KEY")));
}
