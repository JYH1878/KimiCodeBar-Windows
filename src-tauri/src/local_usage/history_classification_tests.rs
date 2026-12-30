//! The pre-statistics tray and history routes share this ledger.
use super::*;
use serde_json::json;

#[test]
fn history_classification_obscures_unsafe_models_without_overwriting_a_merged_total() {
    let dir = std::env::temp_dir().join(format!("kcb-history-labels-{}", uuid::Uuid::new_v4()));
    let path = dir.join("scan-state.json");
    let day = NaiveDate::from_ymd_opt(2027, 1, 15).unwrap();
    let legacy = "name-abcdefghijklmnopqrstuvwxyz1234567890";
    let db = open(&path).unwrap();
    for (id, model, tokens) in [("1", legacy, 1), ("2", "unknown", 2), ("3", "Unknown", 4)] {
        db.execute(
            "INSERT INTO usage(source,id,account,time,day,model,tokens,rate_input,rate_cache)
                    VALUES('kimi',?1,'A',0,?2,?3,?4,0,0)",
            params![id, day.to_string(), model, tokens],
        )
        .unwrap();
    }
    let tray = preview_at(&path, vec!["A".into()], day, 0).unwrap();
    let recent = recent_at(&db, day).unwrap();
    let session = query_at(
        &path,
        HistoryFilter {
            session: Some(String::new()),
            ..Default::default()
        },
    )
    .unwrap();
    let flags = [
        json!(tray).to_string().contains(legacy),
        json!(recent).to_string().contains(legacy),
        json!(session).to_string().contains(legacy),
    ];
    drop(db);
    std::fs::remove_dir_all(dir).unwrap();
    println!("legacy name in tray, recent, session: {flags:?}");
    assert_eq!(flags, [false; 3]);
    assert_eq!(tray["A"].today_tokens, 7);
    assert_eq!(tray["A"].by_model.len(), 2);
    assert_eq!(
        tray["A"]
            .by_model
            .iter()
            .find(|r| r.model == "unknown")
            .unwrap()
            .tokens,
        3
    );
    assert_eq!(recent.len(), 2);
    let unknown = recent.iter().find(|r| r.model == "unknown").unwrap();
    assert_eq!((unknown.today, unknown.week), (3, 3));
    assert_eq!(
        session
            .calls
            .iter()
            .map(|c| c.model.as_str())
            .collect::<Vec<_>>(),
        ["unknown", "unknown", "Unknown"]
    );
}

#[test]
fn secondary_display_cannot_reintroduce_a_sensitive_configuration_value() {
    let mut items = vec![
        crate::local_usage::ModelUsage {
            model: "__secondary__".into(),
            tokens: 2,
        },
        crate::local_usage::ModelUsage {
            model: "unknown".into(),
            tokens: 3,
        },
    ];
    crate::local_usage::fold_secondary_model(&mut items, "sk-synthetic-model");
    assert_eq!(items.len(), 1);
    assert_eq!((items[0].model.as_str(), items[0].tokens), ("unknown", 5));
}

#[test]
fn older_history_routes_do_not_expose_malformed_account_or_source_labels() {
    let dir = std::env::temp_dir().join(format!("kcb-history-owner-{}", uuid::Uuid::new_v4()));
    let path = dir.join("scan-state.json");
    let db = open(&path).unwrap();
    db.execute_batch(
        "INSERT INTO usage(source,id,account,time,day,model,tokens,rate_input,rate_cache)
         VALUES ('private/source','1','private/account',0,'2027-01-15','safe',3,0,0),
                ('kimi','2','private/account',0,'2027-01-15','safe',5,0,0),
                ('kimi','3','normal',0,'2027-01-15','safe',7,0,0)",
    )
    .unwrap();
    let recent = recent_at(&db, NaiveDate::from_ymd_opt(2027, 1, 15).unwrap()).unwrap();
    let sessions = query_at(&path, Default::default()).unwrap();
    let exposed = [
        json!(recent).to_string().contains("private/"),
        json!(sessions).to_string().contains("private/"),
    ];
    println!("unsafe account or source in recent, sessions: {exposed:?}");
    drop(db);
    let details = sessions
        .sessions
        .iter()
        .map(|row| {
            let result = query_at(
                &path,
                HistoryFilter {
                    session: Some(String::new()),
                    source: Some(row.source.clone()),
                    account: Some(row.account.clone()),
                    ..Default::default()
                },
            )
            .unwrap();
            result.calls.iter().map(|call| call.tokens).sum::<i64>()
        })
        .collect::<Vec<_>>();
    std::fs::remove_dir_all(dir).unwrap();
    assert_eq!(exposed, [false; 2]);
    assert_eq!(sessions.sessions.len(), 3);
    assert_eq!(
        details,
        sessions
            .sessions
            .iter()
            .map(|s| s.tokens)
            .collect::<Vec<_>>()
    );
    assert_eq!(recent.iter().map(|r| r.today).sum::<u64>(), 15);
}

#[test]
fn same_generation_cache_merges_private_spellings_before_the_top_five_cutoff() {
    let dir = std::env::temp_dir().join(format!("kcb-cached-labels-{}", uuid::Uuid::new_v4()));
    let path = dir.join("scan-state.json");
    let day = NaiveDate::from_ymd_opt(2027, 1, 15).unwrap();
    let db = open(&path).unwrap();
    let mut saved = crate::local_usage::state::fresh_state();
    let bucket = saved.buckets.entry("A".to_owned()).or_default();
    let models = bucket.by_date_model.entry(day.to_string()).or_default();
    for (name, n) in [
        ("sk-synthetic", 6),
        ("unknown", 6),
        ("sk-old", 6),
        ("m1", 11),
        ("m2", 10),
        ("m3", 9),
        ("m4", 8),
        ("m5", 7),
    ] {
        models.insert(name.into(), n);
        db.execute(
            "INSERT INTO usage(source,id,account,time,day,model,tokens,rate_input,rate_cache)
                  VALUES('kimi',?1,'A',0,'2027-01-15',?1,?2,0,0)",
            params![name, n as i64],
        )
        .unwrap();
    }
    bucket.by_date.insert(day.to_string(), 63);
    let second = saved.buckets.entry("B".to_owned()).or_default();
    second.by_date.insert(day.to_string(), 1);
    second
        .by_date_model
        .entry(day.to_string())
        .or_default()
        .insert("sk-cached".into(), 1);
    db.execute_batch(
        "INSERT INTO usage(source,id,account,time,day,model,tokens,rate_input,rate_cache)
                  VALUES('kimi','b','B',0,'2027-01-15','sk-cached',1,0,0)",
    )
    .unwrap();
    drop(db);
    let original = serde_json::to_vec(&saved).unwrap();
    std::fs::write(&path, &original).unwrap();
    let loaded = verified_cache(&path, day);
    let actual = loaded.buckets["A"].finish(day, None, 0);
    let exposed = json!(loaded.buckets["B"].finish(day, None, 0))
        .to_string()
        .contains("sk-cached");
    assert_eq!(std::fs::read(&path).unwrap(), original);
    std::fs::remove_dir_all(dir).unwrap();
    let top = &actual.by_model[0];
    println!("cached first group: {} {}", top.model, top.tokens);
    println!("cached private label exposed: {exposed}");
    assert!(!exposed);
    assert_eq!((top.model.as_str(), top.tokens), ("unknown", 18));
    assert_eq!(actual.by_model.len(), 5);
    assert_eq!(actual.today_tokens, 63);
    assert!(!json!(actual).to_string().contains("sk-"));
}
