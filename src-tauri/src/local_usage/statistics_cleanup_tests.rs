use super::*;
use statistics::retention::{apply_at, preview_at, set_policy_at, Scope};

fn on_day(ms: i64, owner: Option<&str>) -> Scope {
    let day = instant(ms).date_naive();
    Scope {
        from: Some(day),
        through: day,
        account: owner.map(str::to_owned),
        all_accounts: owner.is_none(),
    }
}

fn purge(f: &Fixture, scope: &Scope, now: i64) -> u64 {
    let preview = preview_at(&f.path, scope, instant(now)).unwrap();
    let applied = apply_at(&f.path, scope, &preview.token, instant(now)).unwrap();
    assert_eq!(applied, preview.calls);
    applied
}

fn visible(f: &Fixture) -> Vec<String> {
    f.ledger()
        .prepare(
            "SELECT json_array(source,id,account,time,day,model,tokens,input,output,cache,
        rate_input,rate_cache,project,project_name,agent,raw_input,cache_write,reasoning,complete,
        session,parent,workflow,file_alias,copy_proof)
        FROM usage WHERE account<>'' ORDER BY id,source",
        )
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<rusqlite::Result<Vec<_>>>()
        .unwrap()
}

fn seed_scope(f: &Fixture) -> i64 {
    let db = f.ledger();
    let ms = Utc
        .with_ymd_and_hms(2026, 12, 31, 0, 0, 0)
        .unwrap()
        .timestamp_millis();
    for (id, owner, time) in [
        ("before", "a", ms - 1),
        ("early", "a", ms),
        ("late", "a", ms + 86_400_000 - 1),
        ("after", "a", ms + 86_400_000),
        ("independent", "b", ms),
        ("none", "unassigned", ms),
    ] {
        db.execute("INSERT INTO usage(source,id,account,day,time,model,tokens,rate_input,rate_cache,agent,complete)
             VALUES('kimi',?1,?2,date(?3/1000,'unixepoch'),?3,'k3',12,11,1,'main',1)",
            params![id,owner,time]).unwrap();
    }
    ms
}

#[test]
fn manual_cleanup_spares_other_accounts_and_both_date_boundaries() {
    let f = Fixture::new();
    let ms = seed_scope(&f);
    let scope = on_day(ms, Some("a"));
    let before = visible(&f);
    let expected: Vec<_> = before
        .iter()
        .filter(|row| !row.contains("\"early\"") && !row.contains("\"late\""))
        .cloned()
        .collect();
    assert_eq!(expected.len(), 4);
    let preview = preview_at(&f.path, &scope, instant(NOW)).unwrap();
    assert_eq!(preview.calls, 2);
    assert_eq!(preview.tokens, Some(24));
    assert_eq!(preview.accounts, 1);
    assert_eq!(
        visible(&f),
        before,
        "cancelling after preview cannot mutate a row"
    );
    assert_eq!(
        apply_at(&f.path, &scope, &preview.token, instant(NOW)).unwrap(),
        2
    );
    let after = visible(&f);
    let changed_outside = expected.iter().filter(|row| !after.contains(row)).count();
    println!(
        "requested=2 removed={} changed_outside={changed_outside}",
        before.len() - after.len()
    );
    assert_eq!(changed_outside, 0);
    assert_eq!(after, expected);
    assert_eq!(
        f.ledger()
            .query_row("SELECT n FROM account_count WHERE account='a'", [], |r| r
                .get::<_, i64>(
                0
            ))
            .unwrap(),
        2
    );
    assert_eq!(load_state(&f.path).buckets["a"].events, 2);
    assert_eq!(load_state(&f.path).buckets["b"].events, 1);
    assert_eq!(
        apply_at(&f.path, &scope, &preview.token, instant(NOW)),
        Err(statistics::Error::Stale)
    );
}

#[test]
fn changed_owner_bad_dates_stale_preview_and_sql_failure_cannot_erase_any_call() {
    let f = Fixture::new();
    let ms = seed_scope(&f);
    let scope = on_day(ms, Some("a"));
    let before = visible(&f);
    let preview = preview_at(&f.path, &scope, instant(NOW)).unwrap();
    for wrong in [
        Scope {
            all_accounts: true,
            ..scope.clone()
        },
        Scope {
            account: None,
            ..scope.clone()
        },
        Scope {
            from: scope.through.succ_opt(),
            ..scope.clone()
        },
        on_day(NOW + 86_400_000, None),
    ] {
        assert!(preview_at(&f.path, &wrong, instant(NOW)).is_err());
    }
    assert_eq!(
        apply_at(&f.path, &on_day(ms, None), &preview.token, instant(NOW)),
        Err(statistics::Error::Stale)
    );
    let db = f.ledger();
    db.execute("UPDATE generation SET value=value+1", [])
        .unwrap();
    assert_eq!(
        apply_at(&f.path, &scope, &preview.token, instant(NOW)),
        Err(statistics::Error::Stale)
    );
    let preview = preview_at(&f.path, &scope, instant(NOW)).unwrap();
    db.execute_batch(
        "CREATE TRIGGER stop_second BEFORE UPDATE OF account ON usage
        WHEN (SELECT count(*) FROM usage WHERE account='')=1
        BEGIN SELECT raise(ABORT,'synthetic rollback'); END",
    )
    .unwrap();
    assert_eq!(
        apply_at(&f.path, &scope, &preview.token, instant(NOW)),
        Err(statistics::Error::Unavailable)
    );
    assert_eq!(visible(&f), before);
    assert_eq!(
        preview_at(&f.path, &scope, instant(NOW)).unwrap().token,
        preview.token
    );
    assert!(!f.path.exists());
}

#[test]
fn purge_scrubs_all_sources_and_replay_evidence_without_deleting_logs_or_backups() {
    let f = Fixture::new();
    fill_sources(&f, NOW);
    let backup = f.root.join("scan-state.zcode-backup-keep.sqlite");
    fs::write(&backup, "keep-me").unwrap();
    let wire = f.root.join("kimi/sessions/workspace/session/wire.jsonl");
    let previous = fs::read(&wire).unwrap();
    assert_eq!(f.scan(NOW).health.unassigned.today_tokens, 100);
    assert_eq!(purge(&f, &on_day(NOW, None), NOW), 5);
    assert_eq!(fs::read(&wire).unwrap(), previous);
    assert_eq!(fs::read_to_string(&backup).unwrap(), "keep-me");
    assert!(visible(&f).is_empty());
    assert_eq!(load_state(&f.path).buckets["unassigned"].events, 0);
    for i in 0..3 {
        if i != 0 {
            fs::remove_file(&f.path).unwrap();
        }
        let view = f.scan(NOW);
        assert_eq!(view.health.state, ScanStatus::Ok);
        assert_eq!(view.health.unassigned.today_tokens, 0);
        assert!(visible(&f).is_empty());
        let report = overview_at(&f.path, &Filter::default(), instant(NOW)).unwrap();
        assert_eq!((report.current.calls, report.current.tokens), (0, None));
        let db = f.ledger();
        assert_eq!(db.query_row("SELECT count(*) FROM usage WHERE account='' AND time=0 AND tokens=0
             AND project IS NULL AND agent IS NULL AND cache_write IS NULL AND raw_input IS NULL AND session IS NULL",[],|r|r.get::<_,i64>(0)).unwrap(),5);
        let evidence: String = db
            .query_row(
                "SELECT group_concat(data) FROM identity_evidence",
                [],
                |r| r.get(0),
            )
            .unwrap();
        for marker in [
            "demo",
            "private-dialog",
            "opus",
            "private-agent",
            "project_name",
            "cache_write",
            "raw_input",
        ] {
            assert!(!evidence.contains(marker), "{marker}");
        }
    }
    let oc = Connection::open(f.root.join("oc/opencode.db")).unwrap();
    oc.execute(
        "UPDATE message SET data=json_set(data,'$.tokens.input',30)",
        [],
    )
    .unwrap();
    let z = Connection::open(f.root.join("zcode/cli/db/db.sqlite")).unwrap();
    z.execute(
        "UPDATE model_usage SET span_id='other',input_tokens=99,computed_total_tokens=101",
        [],
    )
    .unwrap();
    f.log(
        "claude/projects/p/copy.jsonl",
        &[json!({"type":"assistant","timestamp":timestamp(NOW),
        "requestId":"req","message":{"id":"msg","usage":{"input_tokens":1000}}})],
    );
    fs::remove_file(&f.path).unwrap();
    assert_eq!(f.scan(NOW).health.unassigned.today_tokens, 0);
    assert!(
        visible(&f).is_empty(),
        "revisions and unpaired aliases stay erased"
    );
}

#[test]
fn a_late_database_counterpart_cannot_reimport_an_erased_rollout() {
    let f = Fixture::new();
    f.log("zcode/cli/rollout/model-io-s.jsonl", &[rollout(NOW)]);
    assert_eq!(f.scan(NOW).health.unassigned.today_tokens, 20);
    assert_eq!(purge(&f, &on_day(NOW, None), NOW), 1);
    insert_z(&f.zdb(), NOW);
    for _ in 0..2 {
        fs::remove_file(&f.path).unwrap();
        assert_eq!(f.scan(NOW).health.unassigned.today_tokens, 0);
        assert!(visible(&f).is_empty());
    }
}

#[test]
fn partial_zcode_cleanup_keeps_other_backfill_rows_reversible_and_backup_unchanged() {
    let f = Fixture::new();
    let root = f.root.join("zcode");
    let z = f.zdb();
    insert_z(&z, NOW);
    let channel = "account:bigmodel-individual-coding-plan";
    z.execute("UPDATE model_usage SET provider_id=?1", [channel])
        .unwrap();
    z.execute("INSERT INTO model_usage SELECT 'old', 'old-request',0,'other',turn_id,trace_id,provider_id,
            model_id,completed_at-86400000, input_tokens,output_tokens,cache_read_input_tokens,
            computed_total_tokens,status,cache_write_input_tokens,project_id,agent_id,NULL FROM model_usage",[]).unwrap();
    f.scan(NOW);
    let scope = zcode_attribution::Scope {
        channel: channel.into(),
        account: "glm-a".into(),
        from_ms: NOW - 86_400_000,
        through_ms: NOW,
        workflow: zcode_attribution::WorkflowScope::All,
    };
    let preview = zcode_attribution::preview_at(&f.path, &root, &scope).unwrap();
    assert_eq!(
        zcode_attribution::apply_at(&f.path, &root, &scope, &preview.token).unwrap(),
        2
    );
    let backup = fs::read_dir(&f.root)
        .unwrap()
        .map(|r| r.unwrap().path())
        .find(|p| p.to_string_lossy().contains("zcode-backup-"))
        .unwrap();
    let original = fs::read(&backup).unwrap();
    assert_eq!(purge(&f, &on_day(NOW - 86_400_000, Some("glm-a")), NOW), 1);
    assert_eq!(
        zcode_attribution::undo_at(&f.path, &root, &preview.token).unwrap(),
        1
    );
    assert_eq!(
        zcode_attribution::undo_at(&f.path, &root, &preview.token).unwrap(),
        0
    );
    assert_eq!(fs::read(backup).unwrap(), original);
    fs::remove_file(&f.path).unwrap();
    assert_eq!(f.scan(NOW).health.unassigned.today_tokens, 20);
    assert_eq!(visible(&f).len(), 1);
}

#[test]
fn retention_is_opt_in_persistent_and_uses_the_start_of_the_first_retained_day() {
    for days in [30u16, 90, 180, 365] {
        let f = Fixture::new();
        let zone = FixedOffset::west_opt(5 * 3600).unwrap();
        let now = zone.with_ymd_and_hms(2026, 3, 1, 4, 0, 0).unwrap();
        let boundary = zone.with_ymd_and_hms(2026, 3, 1, 0, 0, 0).unwrap()
            - chrono::Duration::days(i64::from(days - 1));
        let ms = boundary.timestamp_millis();
        let source = "kimi/sessions/w/s/wire.jsonl";
        f.log(source, &[wire(ms - 1), wire(ms), wire(ms + 1)]);
        let run = || {
            engine::scan_full(
                &[(f.root.join("kimi/sessions"), Attribution::default())],
                &HarnessInput::default(),
                &f.path,
                now.timestamp_millis(),
                &zone,
            )
        };
        run();
        assert_eq!(visible(&f).len(), 3);
        assert!(set_policy_at(&f.path, Some(3)).is_err());
        run();
        assert_eq!(visible(&f).len(), 3);
        set_policy_at(&f.path, Some(days)).unwrap();
        assert_eq!(
            f.ledger()
                .query_row("SELECT retention FROM statistics_meta", [], |r| r
                    .get::<_, u16>(0))
                .unwrap(),
            days
        );
        run();
        assert_eq!(visible(&f).len(), 2);
        assert_eq!(
            f.ledger()
                .query_row("SELECT min(time) FROM usage WHERE account<>''", [], |r| r
                    .get::<_, i64>(
                    0
                ))
                .unwrap(),
            ms
        );
        fs::remove_file(&f.path).unwrap();
        f.log(
            source,
            &[wire(ms - 1), wire(ms), wire(ms + 1), wire(ms - 2)],
        );
        run();
        assert_eq!(visible(&f).len(), 2);
        set_policy_at(&f.path, None).unwrap();
        fs::remove_file(&f.path).unwrap();
        run();
        assert_eq!(
            visible(&f).len(),
            2,
            "disabling retention cannot revive old IDs"
        );
        f.log(
            source,
            &[
                wire(ms - 1),
                wire(ms),
                wire(ms + 1),
                wire(ms - 2),
                wire(ms - 3),
            ],
        );
        run();
        assert_eq!(
            visible(&f).len(),
            3,
            "newly discovered history is preserved once disabled"
        );
    }
}

fn observation<T: TimeZone>(db: &mut Connection, at: &DateTime<T>, source: &str) {
    let mut ok = LocalSourceHealth::new(source, 1, SourceState::Ok);
    ok.files = 1;
    let tx = db.transaction().unwrap();
    statistics::coverage::observe(&tx, at, &[ok]).unwrap();
    tx.commit().unwrap();
}

#[test]
fn deleting_in_another_zone_cannot_certify_zero_for_an_overlapping_local_day() {
    let f = Fixture::new();
    let east = FixedOffset::east_opt(8 * 3600).unwrap();
    let midnight = east.with_ymd_and_hms(2027, 1, 16, 0, 0, 0).unwrap();
    let mut db = f.ledger();
    let now = midnight + chrono::Duration::hours(8);
    let call = now - chrono::Duration::minutes(30);
    db.execute(
        "INSERT INTO usage(source,id,account,time,day,model,tokens,rate_input,rate_cache,complete)
        VALUES('kimi','a1','a',?1,'2027-01-16','k3',40,30,0,1)",
        [call.timestamp_millis()],
    )
    .unwrap();
    for i in 0..=32 {
        observation(
            &mut db,
            &(midnight + chrono::Duration::minutes(i * 15)),
            kinds::KIMI_CLI,
        );
    }
    let read = |id: &str| {
        overview_at(
            &f.path,
            &Filter {
                days: 1,
                account: Some(id.into()),
                ..Default::default()
            },
            now,
        )
        .unwrap()
        .current
        .tokens
    };
    assert_eq!(read("a"), Some(40));
    assert_eq!(read("b"), Some(0));
    // The call occurred at 23:30 UTC on January 15, 07:30 in UTC+8.
    assert_eq!(
        purge(
            &f,
            &on_day(call.timestamp_millis(), Some("a")),
            now.timestamp_millis()
        ),
        1
    );
    assert_eq!(read("a"), None);
    assert_eq!(read("b"), Some(0));
}

#[test]
fn a_different_source_across_midnight_cannot_certify_yesterday() {
    let f = Fixture::new();
    let mut db = f.ledger();
    let midnight = Utc.with_ymd_and_hms(2027, 1, 16, 0, 0, 0).unwrap();
    for i in 0..96 {
        observation(
            &mut db,
            &(midnight + chrono::Duration::minutes(i * 15)),
            kinds::KIMI_CLI,
        );
    }
    let next = midnight + chrono::Duration::days(1);
    observation(&mut db, &next, kinds::CODEX);
    let report = overview_at(
        &f.path,
        &Filter {
            days: 1,
            source: Some("codex".into()),
            ..Default::default()
        },
        next,
    )
    .unwrap();
    assert_eq!(report.current.tokens, Some(0));
    assert_eq!(report.previous.tokens, None);
}

#[test]
fn unknown_drilldown_matches_null_and_legacy_sentinel_in_the_same_facet() {
    let f = Fixture::new();
    let db = f.ledger();
    for (id, dimension) in [("a", Some("unknown")), ("b", None)] {
        db.execute("INSERT INTO usage(source,id,account,time,day,model,tokens,rate_input,rate_cache,project,agent)
                VALUES ('kimi',?1,'owner',?2,'2027-01-15','k3',10,0,0,?3,?3)",params![id,NOW,dimension]).unwrap();
    }
    let all = overview_at(&f.path, &Filter::default(), instant(NOW)).unwrap();
    let filtered = overview_at(
        &f.path,
        &Filter {
            project: Some("unknown".into()),
            agent: Some("unknown".into()),
            ..Default::default()
        },
        instant(NOW),
    )
    .unwrap();
    assert_eq!(all.facets.project.entries[0].calls, 2);
    assert_eq!(filtered.current.calls, all.facets.project.entries[0].calls);
    assert_eq!(filtered.current.tokens, all.facets.agent.entries[0].tokens);
}

#[test]
fn committed_cleanup_wins_even_if_the_derived_cache_replace_fails() {
    let f = Fixture::new();
    f.log(
        "kimi/sessions/w/s/wire.jsonl",
        &[wire(NOW), wire(NOW - 86_400_000)],
    );
    let first = f.scan(NOW);
    assert_eq!(first.health.unassigned.today_tokens, 20);
    let scope = on_day(NOW, None);
    let proof = preview_at(&f.path, &scope, instant(NOW)).unwrap();
    let blocked = f.root.join("scan-state.json.tmp");
    fs::create_dir(&blocked).unwrap();
    assert_eq!(
        apply_at(&f.path, &scope, &proof.token, instant(NOW)),
        Err(statistics::Error::CacheFailed)
    );
    assert_eq!(visible(&f).len(), 1);
    let now = instant(NOW);
    let health = engine::persisted_health(&f.path, now.date_naive());
    assert_eq!(health.unassigned.today_tokens, 0);
    assert_eq!(health.unassigned.week_tokens, 20);
    assert_eq!(
        overview_at(&f.path, &Filter::default(), now)
            .unwrap()
            .current
            .calls,
        1
    );
    fs::remove_dir(blocked).unwrap();
    let replay = f.scan(NOW);
    assert_eq!(replay.health.unassigned.today_tokens, 0);
    assert_eq!(replay.health.unassigned.week_tokens, 20);
    assert_eq!(load_state(&f.path).buckets["unassigned"].events, 1);
}

#[test]
fn same_message_other_owner_survives_partial_redaction_rebuild_and_revision() {
    let f = Fixture::new();
    let home = f.root.join("claude");
    let harness = HarnessInput {
        claude_dir: Some(home.clone()),
        key_accounts: vec![
            ("demo-one".into(), "one".into()),
            ("demo-two".into(), "two".into()),
        ],
        ..Default::default()
    };
    let message = |key: &str, amount: u64| {
        json!({"type":"assistant","requestId":key,"timestamp":timestamp(NOW),
        "cwd":"/work/demo","message":{"id":"shared","model":"model","usage":{"input_tokens":amount}}})
    };
    let scan = || engine::scan_full(&[], &harness, &f.path, NOW, &Utc);
    let account = |value: &str| {
        fs::write(
            home.join("settings.json"),
            json!({"env":{"ANTHROPIC_AUTH_TOKEN":value}}).to_string(),
        )
        .unwrap()
    };
    f.log("claude/projects/p/first.jsonl", &[message("first", 11)]);
    account("demo-one");
    assert_eq!(scan().for_account("one").today_tokens, 11);
    account("demo-two");
    f.log("claude/projects/p/second.jsonl", &[message("second", 21)]);
    assert_eq!(scan().for_account("two").today_tokens, 21);
    let before = visible(&f);
    let unaffected = before
        .iter()
        .find(|v| v.contains("\"two\""))
        .unwrap()
        .clone();
    assert_eq!(purge(&f, &on_day(NOW, Some("one")), NOW), 1);
    fs::remove_file(&f.path).unwrap();
    let view = scan();
    assert_eq!(view.for_account("one").today_tokens, 0);
    assert_eq!(visible(&f), [unaffected]);
    account("demo-one");
    f.log(
        "claude/projects/p/revision.jsonl",
        &[message("first", 99), message("second", 23)],
    );
    let revised = scan();
    assert_eq!(revised.for_account("one").today_tokens, 0);
    assert_eq!(revised.for_account("two").today_tokens, 23);
    assert_eq!(visible(&f).len(), 1);
}
