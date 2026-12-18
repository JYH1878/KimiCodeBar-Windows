use super::*;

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
