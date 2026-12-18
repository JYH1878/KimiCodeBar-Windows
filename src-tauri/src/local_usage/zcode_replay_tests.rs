use super::*;

fn assert_account_days(path: &Path, expected: &[(&str, i64, &str, u64, u64, u64)]) {
    let ledger = state::load_state(path);
    let zone = chrono::FixedOffset::east_opt(28800).unwrap();
    let mut all = std::collections::BTreeMap::new();
    for &(account, time, model, tokens, input, cache) in expected {
        let day = date_key(time, &zone).unwrap();
        let bucket = &ledger.buckets[account];
        assert_eq!(bucket.by_date[&day], tokens);
        assert_eq!(bucket.by_date_input[&day], input);
        assert_eq!(
            bucket.by_date_cache_read.get(&day).copied().unwrap_or(0),
            cache
        );
        assert_eq!(bucket.by_date_model[&day][model], tokens);
        let (sum, count) = all.entry(account).or_insert((0, 0));
        *sum += tokens;
        *count += 1;
    }
    for (account, bucket) in &ledger.buckets {
        let (tokens, events) = all.get(account.as_str()).copied().unwrap_or_default();
        assert_eq!(bucket.by_date.values().sum::<u64>(), tokens);
        assert_eq!(
            bucket
                .by_date_model
                .values()
                .flat_map(|m| m.values())
                .sum::<u64>(),
            tokens
        );
        assert_eq!(bucket.events, events);
    }
}

#[test]
fn revised_projections_replay_all_source_orders_and_survive_rotation() {
    let yesterday = NOW - 86_400_000;
    for order in [
        [0, 1, 2],
        [0, 2, 1],
        [1, 0, 2],
        [1, 2, 0],
        [2, 0, 1],
        [2, 1, 0],
    ] {
        let root = scratch();
        let path = root.join("state.json");
        let harness = HarnessInput {
            zcode_dir: Some(root.clone()),
            key_accounts: vec![
                ("old-key".into(), "old".into()),
                ("new-key".into(), "new".into()),
            ],
            ..Default::default()
        };
        let config = root.join("v2/config.json");
        fs::create_dir_all(config.parent().unwrap()).unwrap();
        let set_key = |key| {
            fs::write(
                &config,
                json!({"provider":{"p":{"options":{"apiKey":key}}}}).to_string(),
            )
            .unwrap();
        };
        set_key("old-key");
        let mut database = None;
        for source in order {
            match source {
                0 => {
                    let db = zdb(&root);
                    add(&db, "a", "s", 0, "completed");
                    db.execute_batch("ALTER TABLE model_usage ADD COLUMN span_id TEXT")
                        .unwrap();
                    database = Some(db);
                }
                1 => write_sdk_span(&root, "p", 1, "sdk-a"),
                2 => mirror(&root, "rollout-a", 1, -86_400_000),
                _ => unreachable!(),
            }
            scan(&harness, &path);
        }
        let db = database.unwrap();
        let initial = [("old", NOW, "m", 70, 60, 20)];
        // The SDK alias needs its span to link to the canonical DB model.
        let sdk_path = root.join("cli/log/p-1-sdk-a.jsonl");
        let sdk_today = fs::read_to_string(&sdk_path).unwrap();
        let today_string = chrono::DateTime::from_timestamp_millis(NOW)
            .unwrap()
            .to_rfc3339();
        let yesterday_string = chrono::DateTime::from_timestamp_millis(yesterday)
            .unwrap()
            .to_rfc3339();
        let sdk_yesterday = sdk_today.replace(&today_string, &yesterday_string);
        let rotate = sdk_path.with_file_name("rotated.jsonl");
        fs::rename(&sdk_path, &rotate).unwrap();
        // Replaying the same SDK span from another file is a single call.
        fs::write(&sdk_path, "").unwrap();
        scan(&harness, &path);
        let first = [initial[0], ("old", NOW, "alias", 70, 60, 0)];
        assert_eq!(scan(&harness, &path).for_account("old").today_tokens, 140);

        db.execute("UPDATE model_usage SET span_id='sdk-a'", [])
            .unwrap();
        scan(&harness, &path);
        assert_account_days(&path, &initial);

        // A revision moves the DB and its matched rollout to yesterday.
        // Change the DB span and restore the original SDK accounting.
        db.execute(
            "UPDATE model_usage SET span_id='db-b', completed_at=?1, input_tokens=61,
             cache_read_input_tokens=21, computed_total_tokens=71",
            [yesterday],
        )
        .unwrap();
        // A same-content rewrite of the rotated log must not add usage.
        fs::write(&rotate, &sdk_today).unwrap();
        let corrected = [("old", yesterday, "m", 71, 61, 21), first[1]];
        scan(&harness, &path);
        assert_account_days(&path, &corrected);

        // Return to the original span, keeping the amount and date revision.
        db.execute("UPDATE model_usage SET span_id='sdk-a'", [])
            .unwrap();
        for replay in [&path, &path, &root.join("fresh-before-switch")] {
            scan(&harness, replay);
            assert_account_days(replay, &corrected[..1]);
        }

        set_key("new-key");
        // Add another call after a switch by replacing the database with
        // the same authoritative row and one new row.
        drop(db);
        let db_path = root.join("cli/db/db.sqlite");
        fs::rename(&db_path, db_path.with_file_name("prior.sqlite")).unwrap();
        let replacement = zdb(&root);
        add(&replacement, "a", "s", 0, "completed");
        add(&replacement, "b", "new", 0, "completed");
        replacement
            .execute_batch("ALTER TABLE model_usage ADD COLUMN span_id TEXT")
            .unwrap();
        replacement
            .execute(
                "UPDATE model_usage SET span_id='sdk-a',completed_at=?1,input_tokens=61,
             cache_read_input_tokens=21,computed_total_tokens=71 WHERE id='a/0'",
                [yesterday],
            )
            .unwrap();

        // A projection with no historical attribution evidence on a fresh
        // ledger follows the current key. A restart retains the old account.
        let historical = [corrected[0], ("new", NOW, "m", 70, 60, 20)];
        let fresh = root.join("fresh-after-switch");
        for replay in [&path, &path] {
            scan(&harness, replay);
            assert_account_days(replay, &historical);
        }
        scan(&harness, &fresh);
        assert_account_days(
            &fresh,
            &[("new", yesterday, "m", 71, 61, 21), historical[1]],
        );
        // A truncated and re-appended SDK projection is recognized by span.
        fs::write(&rotate, "").unwrap();
        scan(&harness, &path);
        fs::write(&rotate, sdk_yesterday).unwrap();
        scan(&harness, &path);
        assert_account_days(&path, &historical);
    }
}
