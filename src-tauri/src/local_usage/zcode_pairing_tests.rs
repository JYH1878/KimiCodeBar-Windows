use super::*;

#[test]
fn membership_binding_only_owns_new_calls_on_its_exact_channel() {
    let root = scratch();
    let db = zdb(&root);
    add(&db, "before", "s", 0, "completed");
    add(&db, "after", "s", 0, "completed");
    add(&db, "unknown", "s", 0, "completed");
    db.execute_batch(
        "ALTER TABLE model_usage ADD COLUMN started_at INTEGER;
         UPDATE model_usage SET provider_id='account:bigmodel-individual-coding-plan'
         WHERE logical_request_id<>'unknown';
         UPDATE model_usage SET completed_at=completed_at-100
         WHERE logical_request_id='before';
         UPDATE model_usage SET started_at=completed_at-10",
    )
    .unwrap();
    let mut input = HarnessInput {
        zcode_dir: Some(root.clone()),
        zcode_bindings: vec![(
            "account:bigmodel-individual-coding-plan".into(),
            "glm-a".into(),
            NOW - 50,
        )],
        ..Default::default()
    };
    let state = root.join("state");
    let view = scan(&input, &state);
    assert_eq!(view.for_account("glm-a").today_tokens, 70);
    assert_eq!(view.health.unassigned.today_tokens, 140);
    assert_eq!(view.for_account("glm-b").today_tokens, 0);

    let add_later = |id: &str, delay: i64, status: &str| {
        db.execute(
            "INSERT INTO model_usage VALUES (?1,?1,0,'s','t','trace',
             'account:bigmodel-individual-coding-plan','m',?2,60,10,20,70,?3,?4)",
            rusqlite::params![id, NOW + delay, status, NOW + delay - 1],
        )
        .unwrap();
    };
    add_later("next", 20, "error");
    db.execute_batch(
        "UPDATE model_usage SET input_tokens=65,computed_total_tokens=75
         WHERE logical_request_id='after'",
    )
    .unwrap();
    input.zcode_bindings[0].1 = "glm-b".into();
    input.zcode_bindings[0].2 = NOW;
    fs::remove_file(&state).unwrap();
    let view = scan(&input, &state);
    assert_eq!(view.for_account("glm-a").today_tokens, 75);
    assert_eq!(view.for_account("glm-b").today_tokens, 70);
    assert_eq!(view.health.unassigned.today_tokens, 140);

    input.zcode_bindings.clear();
    add_later("unbound", 40, "cancelled");
    let view = scan(&input, &state);
    assert_eq!(view.for_account("glm-b").today_tokens, 70);
    assert_eq!(view.health.unassigned.today_tokens, 210);
}

#[test]
fn membership_backfill_is_scoped_atomic_and_replayable() {
    use super::super::zcode_attribution::{apply_at, preview_at, undo_at, Scope, WorkflowScope};
    let root = scratch();
    let db = zdb(&root);
    add(&db, "first", "workflow", 0, "completed");
    add(&db, "second", "ordinary", 1, "error");
    add(&db, "other", "s", 0, "completed");
    db.execute_batch(
        "CREATE TABLE dwf_actor(session_id TEXT,run_id TEXT);
         INSERT INTO dwf_actor VALUES('workflow','run');
         UPDATE model_usage SET provider_id='account:bigmodel-individual-coding-plan'
         WHERE logical_request_id<>'other'",
    )
    .unwrap();
    let input = HarnessInput {
        zcode_dir: Some(root.clone()),
        ..Default::default()
    };
    let path = root.join("state.json");
    assert_eq!(scan(&input, &path).health.unassigned.today_tokens, 210);

    let mut scope = Scope {
        channel: "account:bigmodel-individual-coding-plan".into(),
        account: "glm-a".into(),
        from_ms: NOW,
        through_ms: NOW,
        workflow: WorkflowScope::Workflow,
    };
    let scoped = preview_at(&path, &root, &scope).unwrap();
    assert_eq!(
        (scoped.calls, scoped.tokens, scoped.workflow_calls),
        (1, 70, 1)
    );
    scope.workflow = WorkflowScope::All;
    let preview = preview_at(&path, &root, &scope).unwrap();
    assert_eq!(
        (preview.calls, preview.tokens, preview.workflow_calls),
        (2, 140, 1)
    );
    assert!(apply_at(&path, &root, &scope, &scoped.token).is_err());

    let ledger = rusqlite::Connection::open(history::path_for(&path)).unwrap();
    ledger
        .execute_batch(
            "CREATE TRIGGER break_transfer BEFORE UPDATE OF account ON usage
         WHEN (SELECT count(*) FROM usage WHERE account='glm-a')=1
         BEGIN SELECT raise(ABORT,'interrupt second transfer'); END;",
        )
        .unwrap();
    assert!(apply_at(&path, &root, &scope, &preview.token).is_err());
    assert_eq!(preview_at(&path, &root, &scope).unwrap().calls, 2);
    ledger.execute_batch("DROP TRIGGER break_transfer").unwrap();

    assert_eq!(apply_at(&path, &root, &scope, &preview.token).unwrap(), 2);
    assert_eq!(apply_at(&path, &root, &scope, &preview.token).unwrap(), 0);
    assert_eq!(preview_at(&path, &root, &scope).unwrap().calls, 0);

    let rollout = root.join("cli/rollout");
    fs::create_dir_all(&rollout).unwrap();
    fs::write(
        rollout.join("model-io-m.jsonl"),
        format!(
            "{}\n",
            json!({
                "sessionId": "ordinary",
                "turnId": "t",
                "traceId": "trace",
                "model": {"providerId": scope.channel, "modelId": "m"},
                "attempt": 2,
                "requestId": "second",
                "completedAt": chrono::DateTime::from_timestamp_millis(NOW).unwrap().to_rfc3339(),
                "response": {"usage": {"inputTokens": 60, "outputTokens": 10, "cacheReadTokens": 20}},
            })
        ),
    )
    .unwrap();
    db.execute_batch(
        "UPDATE model_usage SET input_tokens=61,computed_total_tokens=71
         WHERE logical_request_id='first'",
    )
    .unwrap();
    for rebuild in [false, true] {
        if rebuild {
            fs::remove_file(&path).unwrap();
        }
        let view = scan(&input, &path);
        let assigned = view.for_account("glm-a");
        assert_eq!(assigned.today_tokens, 141);
        assert_eq!(assigned.yesterday_tokens, 0);
        assert_eq!(assigned.daily.iter().map(|d| d.tokens).sum::<u64>(), 141);
        assert_eq!(assigned.by_model[0].tokens, 141);
        assert_eq!(assigned.today_cache_hit_rate, Some(40.0 / 121.0));
        assert_eq!(view.health.unassigned.today_tokens, 70);
    }
    drop(db);
    fs::remove_file(root.join("cli/db/db.sqlite")).unwrap();
    assert_eq!(scan(&input, &path).for_account("glm-a").today_tokens, 141);
    assert_eq!(undo_at(&path, &root, &preview.token).unwrap(), 2);
    assert_eq!(undo_at(&path, &root, &preview.token).unwrap(), 0);
    let view = scan(&input, &path);
    assert_eq!(view.for_account("glm-a").today_tokens, 0);
    assert_eq!(view.health.unassigned.today_tokens, 211);
}

#[test]
fn membership_backfill_spans_days_without_reassigning_other_channels() {
    use super::super::zcode_attribution::{apply_at, preview_at, undo_at, Scope, WorkflowScope};
    let root = scratch();
    let db = zdb(&root);
    add(&db, "today", "same", 0, "completed");
    add(&db, "yesterday", "same", 1, "completed");
    add(&db, "start", "same", 2, "completed");
    db.execute_batch(
        "UPDATE model_usage SET provider_id='account:bigmodel-individual-coding-plan'
          WHERE logical_request_id<>'start';
         UPDATE model_usage SET provider_id='account:bigmodel-start-plan'
          WHERE logical_request_id='start';
         UPDATE model_usage SET completed_at=completed_at-86400000
          WHERE logical_request_id='yesterday';",
    )
    .unwrap();
    let input = HarnessInput {
        zcode_dir: Some(root.clone()),
        ..Default::default()
    };
    let path = root.join("state.json");
    assert_eq!(scan(&input, &path).health.unassigned.today_tokens, 140);
    let scope = Scope {
        channel: "account:bigmodel-individual-coding-plan".into(),
        account: "glm-a".into(),
        from_ms: NOW - 86_400_000,
        through_ms: NOW,
        workflow: WorkflowScope::All,
    };
    let preview = preview_at(&path, &root, &scope).unwrap();
    assert_eq!((preview.calls, preview.tokens), (2, 140));
    assert_eq!(apply_at(&path, &root, &scope, &preview.token).unwrap(), 2);
    let view = scan(&input, &path);
    assert_eq!(view.for_account("glm-a").today_tokens, 70);
    assert_eq!(view.for_account("glm-a").yesterday_tokens, 70);
    assert_eq!(view.health.unassigned.today_tokens, 70);
    let overlap = Scope {
        from_ms: NOW,
        ..scope
    };
    assert_eq!(preview_at(&path, &root, &overlap).unwrap().calls, 0);
    assert_eq!(undo_at(&path, &root, &preview.token).unwrap(), 2);
    assert_eq!(scan(&input, &path).health.unassigned.today_tokens, 140);
}

#[test]
fn membership_binding_suspends_when_login_artifacts_change() {
    use super::super::zcode_attribution::{bindings, set_binding_at};
    let root = scratch();
    let db = zdb(&root);
    add(&db, "previous", "s", 0, "completed");
    db.execute_batch(
        "ALTER TABLE model_usage ADD COLUMN started_at INTEGER;
         UPDATE model_usage SET provider_id='account:bigmodel-start-plan',started_at=completed_at-1",
    )
    .unwrap();
    let input = HarnessInput {
        zcode_dir: Some(root.clone()),
        ..Default::default()
    };
    let path = root.join("state.json");
    scan(&input, &path);
    let v2 = root.join("v2");
    fs::create_dir_all(&v2).unwrap();
    fs::write(v2.join("credential-source"), "fixture").unwrap();
    let channel = "account:bigmodel-start-plan";
    set_binding_at(&path, &root, channel, Some("glm-a"), NOW - 50, true).unwrap();
    let first = bindings(&path, &root).unwrap().pop().unwrap();
    assert!(first.active);
    assert_eq!(first.since_ms, NOW - 1);
    set_binding_at(&path, &root, channel, Some("glm-a"), NOW + 1, true).unwrap();
    assert_eq!(bindings(&path, &root).unwrap()[0].since_ms, first.since_ms);
    assert_eq!(
        set_binding_at(&path, &root, channel, Some("glm-b"), NOW + 2, true).unwrap_err(),
        "zcode_binding_conflict"
    );
    assert_eq!(bindings(&path, &root).unwrap()[0].account, "glm-a");

    fs::write(v2.join("credential-source"), "changed fixture").unwrap();
    assert!(!bindings(&path, &root).unwrap()[0].active);
    assert!(set_binding_at(&path, &root, channel, Some("glm-a"), NOW + 9, true).is_err());
    set_binding_at(&path, &root, channel, Some("glm-b"), NOW + 10, false).unwrap();
    let current = bindings(&path, &root).unwrap().pop().unwrap();
    assert!(current.active);
    assert_eq!(
        (current.account.as_str(), current.since_ms),
        ("glm-b", NOW + 10)
    );
    history::erase_account(&path, "glm-b").unwrap();
    assert!(bindings(&path, &root).unwrap().is_empty());
}

#[test]
fn database_identity_conflict_restores_previously_matched_sdk() {
    let root = scratch();
    let input = HarnessInput {
        zcode_dir: Some(root.clone()),
        ..Default::default()
    };
    let db = zdb(&root);
    add(&db, "a", "s", 0, "completed");
    db.execute_batch(
        "ALTER TABLE model_usage ADD COLUMN span_id TEXT;
         UPDATE model_usage SET model_id='alias'",
    )
    .unwrap();
    write_sdk_span(&root, "p", 1, "sdk-a");

    let state = root.join("state");
    let tokens = |path: &Path| scan(&input, path).health.unassigned.today_tokens;
    assert_eq!(tokens(&state), 70);
    db.execute("UPDATE model_usage SET span_id='db-b'", [])
        .unwrap();
    assert_eq!(
        [tokens(&state), tokens(&state), tokens(&root.join("fresh"))],
        [140; 3],
    );
}

#[test]
fn competing_sdk_projections_remain_booked_until_identity_resolves() {
    let root = scratch();
    let input = HarnessInput {
        zcode_dir: Some(root.clone()),
        ..Default::default()
    };
    let db = zdb(&root);
    add(&db, "a", "s", 0, "completed");
    db.execute_batch(
        "ALTER TABLE model_usage ADD COLUMN span_id TEXT;
         UPDATE model_usage SET model_id='alias'",
    )
    .unwrap();
    write_sdk_span(&root, "p", 1, "sdk-a");
    let state = root.join("state");
    assert_eq!(scan(&input, &state).health.unassigned.today_tokens, 70);

    write_sdk_span(&root, "p", 1, "sdk-b");
    for path in [&state, &state, &root.join("ambiguous-fresh")] {
        let view = scan(&input, path);
        assert_eq!(view.health.unassigned.today_tokens, 210);
        assert!(view.health.unassigned.ambiguous_pairing);
        assert!(!view.health.unassigned.measured);
        assert!(view.for_account(UNASSIGNED_BUCKET).ambiguous_pairing);
    }

    for (span, expected, ambiguous) in [
        (Some("sdk-a"), 140, false),
        (Some("sdk-b"), 140, false),
        (None, 210, true),
        (Some("elsewhere"), 210, false),
    ] {
        db.execute("UPDATE model_usage SET span_id=?1", [span])
            .unwrap();
        let fresh = root.join(format!("fresh-{span:?}").replace('"', ""));
        for path in [&state, &state, &fresh] {
            let view = scan(&input, path);
            assert_eq!(view.health.unassigned.today_tokens, expected);
            assert_eq!(view.health.unassigned.ambiguous_pairing, ambiguous);
            assert_eq!(view.health.unassigned.events, expected / 70);
        }
    }
}

#[test]
fn stronger_unresolved_span_blocks_weaker_amount_match() {
    let root = scratch();
    let input = HarnessInput {
        zcode_dir: Some(root.clone()),
        ..Default::default()
    };
    let db = zdb(&root);
    add(&db, "anonymous", "s", 0, "completed");
    add(&db, "candidate-a", "s", 1, "completed");
    add(&db, "candidate-b", "s", 2, "completed");
    db.execute_batch(
        "ALTER TABLE model_usage ADD COLUMN span_id TEXT;
         UPDATE model_usage SET model_id='alias';
         UPDATE model_usage SET span_id='sdk-a' WHERE attempt_index>0",
    )
    .unwrap();
    write_sdk_span(&root, "p", 1, "sdk-a");

    let state = root.join("state");
    for path in [&state, &state, &root.join("ambiguous-fresh")] {
        let view = scan(&input, path);
        assert_eq!(view.health.unassigned.today_tokens, 280);
        assert!(view.health.unassigned.ambiguous_pairing);
    }
    db.execute(
        "UPDATE model_usage SET span_id='different' WHERE attempt_index=2",
        [],
    )
    .unwrap();
    for path in [&state, &state, &root.join("resolved-fresh")] {
        let view = scan(&input, path);
        assert_eq!(view.health.unassigned.today_tokens, 210);
        assert!(!view.health.unassigned.ambiguous_pairing);
    }
}

#[test]
fn database_counterpart_stays_revisable_while_its_sdk_copy_is_current() {
    let root = scratch();
    let input = HarnessInput {
        zcode_dir: Some(root.clone()),
        ..Default::default()
    };
    let db = zdb(&root);
    add(&db, "old", "s", 0, "completed");
    db.execute_batch("ALTER TABLE model_usage ADD COLUMN span_id TEXT")
        .unwrap();
    db.execute(
        "UPDATE model_usage SET span_id='sdk-a', completed_at=?1",
        [NOW - HARNESS_DEDUP_MS - 86_400_000],
    )
    .unwrap();
    write_sdk_span(&root, "p", 1, "sdk-a");
    let state = root.join("state");
    assert_eq!(scan(&input, &state).health.unassigned.today_tokens, 0);

    write_sdk_span(&root, "p", 2, "sdk-a");
    assert_eq!(scan(&input, &state).health.unassigned.today_tokens, 70);

    db.execute("UPDATE model_usage SET span_id='db-b'", [])
        .unwrap();
    for path in [&state, &state, &root.join("fresh")] {
        assert_eq!(scan(&input, path).health.unassigned.today_tokens, 140);
    }
}
