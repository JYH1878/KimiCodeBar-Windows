use super::*;

#[test]
fn model_less_step_after_boundary_uses_the_previous_window_and_preserves_booking() {
    let root = std::env::temp_dir().join(format!("kcb-owner-{}", uuid::Uuid::new_v4()));
    let path = root.join("project/session/wire.jsonl");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    // One complete model record before the first 8 MiB boundary, a step
    // with no model after it, then an unassigned model and an unfinished line.
    let record = r#"{"type":"usage.record","model":"deepseek-demo","time":1797304200000,"usage":{"inputOther":5,"output":3}}"#;
    let step = r#"{"type":"context.append_loop_event","event":{"type":"step.end","usage":{"output":7},"llmStreamDurationMs":120},"time":1797304201000}"#;
    let mut bytes = vec![b' '; 5000];
    bytes.extend_from_slice(format!("\n{record}\n").as_bytes());
    bytes.resize(9 * 1024 * 1024, b' ');
    bytes.extend_from_slice(
        format!("\n{step}\ninvalid\n{record}\npartial")
            .replace("deepseek-demo", "other")
            .as_bytes(),
    );
    std::fs::write(&path, bytes).unwrap();
    let file = discover(vec![path], LogKind::Kimi, 0, Some(0), tail::path_key(&root)).remove(0);
    let mut input = Attribution::default();
    input.cli.deepseek_api_key = Some("synthetic".into());
    input.deepseek_accounts.push((
        "owner".into(),
        super::super::AccountCreds {
            api_key: Some("synthetic".into()),
            ..Default::default()
        },
    ));
    let result = scan_wire_file(&file, &input, None, None).unwrap();
    let once = tail::tail_file(&file.path, LogKind::Kimi, None).unwrap();
    let mut original = WireFileScan {
        usage: vec![],
        steps: vec![],
        cursor: once.cursor,
        session_model: None,
        partial_tail: once.partial_tail,
        counts: HarnessCounts::default(),
    };
    collect_wire(&file, &input, &once, &mut original);
    assert_eq!(result.cursor, original.cursor);
    assert_eq!(result.partial_tail, original.partial_tail);
    assert_eq!(result.partial_tail, 7);
    assert_eq!(result.steps, original.steps);
    assert_eq!(result.steps.len(), 1);
    assert_eq!(result.steps[0].0, "owner");
    assert_eq!(result.steps[0].1.output, 7);
    assert_eq!(result.session_model, original.session_model);
    assert_eq!(result.session_model.as_deref(), Some("other"));
    assert_eq!(result.counts.lines, original.counts.lines);
    assert_eq!(result.counts.lines.unrecognized, 1);
    assert_eq!(result.counts.unrecognized, original.counts.unrecognized);
    let totals = |entries| {
        let mut state = super::super::state::fresh_state();
        let mut tally = SourceTally::default();
        tally.add_wire(entries, &mut state, &chrono::Utc);
        assert_eq!(tally.unassigned_events, 1);
        assert_eq!(tally.last_event_at, Some(1_797_304_200_000));
        assert_eq!(state.buckets["owner"].events, 1);
        assert_eq!(state.buckets[UNASSIGNED_BUCKET].events, 1);
        let rows: Vec<_> = state
            .history_changes
            .into_iter()
            .map(|row| match row {
                Change::Wire(owner, event, labels) => (owner, event, labels),
                _ => unreachable!(),
            })
            .collect();
        assert_eq!(rows.len(), 2);
        (serde_json::to_value(state.buckets).unwrap(), rows)
    };
    assert_eq!(totals(result.usage), totals(original.usage));
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn transfer_one_batch_keep_nested_identity_and_replay_order() {
    let root = std::env::temp_dir().join(format!("kcb-batch-{}", uuid::Uuid::new_v4()));
    let path = root.join("project/session/agents/child/wire.jsonl");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let line = r#"{"type":"usage.record","model":"kimi-code/k3","time":1797304200000,"usage":{"inputOther":5,"output":3}}"#;
    let text = format!("{line}\n\n{line}\n");
    std::fs::write(&path, &text).unwrap();
    let source = tail::path_key(&root);
    let file = discover(vec![path], LogKind::Kimi, 0, Some(0), source.clone()).remove(0);
    let input = Attribution::default();
    let result = scan_wire_file(&file, &input, None, None).unwrap();
    assert_eq!(result.usage.len(), 2);
    let unchanged = scan_wire_file(
        &file,
        &input,
        Some(&result.cursor),
        result.session_model.clone(),
    )
    .unwrap();
    assert_eq!(unchanged.cursor, result.cursor);
    assert_eq!(unchanged.session_model, result.session_model);
    assert!(unchanged.usage.is_empty());

    let session = history::fingerprint(&(&source, ["project", "session", "agents", "child"]));
    let parent = history::fingerprint(&(&source, ["project", "session"]));
    let workspace = history::fingerprint(&(&source, "project"));
    let old = result.usage.as_ptr();
    let mut tally = SourceTally::default();
    let mut state = super::super::state::fresh_state();
    tally.add_wire(result.usage, &mut state, &chrono::Utc);
    assert_eq!(state.history_changes.as_ptr(), old);
    assert_eq!(tally.unassigned_events, 2);
    assert_eq!(tally.last_event_at, Some(1_797_304_200_000));
    assert_eq!(state.buckets[UNASSIGNED_BUCKET].events, 2);
    for (i, change) in state.history_changes.iter().enumerate() {
        let Change::Wire(bucket, event, shared) = change else {
            panic!("not a call")
        };
        let id = &event.history;
        let end = if i == 0 { line.len() + 1 } else { text.len() };
        let prefix = tail::fnv_of(&text.as_bytes()[..end]);
        assert_eq!(bucket, UNASSIGNED_BUCKET);
        assert_eq!(id.key, history::fingerprint(&(&file.key, prefix)));
        assert_eq!(shared.session, history::fingerprint(&session));
        assert_eq!(shared.parent, Some(history::fingerprint(&parent)));
        assert_eq!(
            id.copy_proof,
            Some(history::fingerprint(&(&parent, prefix)))
        );
        assert_eq!(shared.agent, "subagent");
        let Change::Wire(_, _, first) = &state.history_changes[0] else {
            unreachable!()
        };
        assert!(std::sync::Arc::ptr_eq(first, shared));
        assert_eq!(
            shared.project.id,
            history::fingerprint(&("kimi-workspace", &workspace))
        );
    }
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn per_record_project_and_agent_override_only_their_file_defaults() {
    let root = std::env::temp_dir().join(format!("kcb-source-{}", uuid::Uuid::new_v4()));
    let path = root.join("demo/session/agents/tool/wire.jsonl");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let first = r#"{"type":"usage.record","model":"kimi-code/k3","time":1797304200000,"usage":{"inputOther":5,"output":3}}"#;
    let second = r#"{"type":"usage.record","model":"kimi-code/k3","time":1797304201000,"cwd":"D:/Demo/Example","agentId":"worker-37","usage":{"inputOther":1,"output":3}}"#;
    std::fs::write(&path, format!("{first}\n{second}\n")).unwrap();
    let source = tail::path_key(&root);
    let file = discover(vec![path], LogKind::Kimi, 0, Some(0), source.clone()).remove(0);
    let at = chrono::DateTime::from_timestamp(1_797_304_202, 0).unwrap();
    let mut state = super::super::state::fresh_state();
    let cursor = root.join("scan-state.json");
    for _ in 0..2 {
        let pending = scan_wire_file(&file, &Attribution::default(), None, None).unwrap();
        let mut tally = SourceTally::default();
        tally.add_wire(pending.usage, &mut state, &chrono::Utc);
        history::commit(
            history::open(&cursor).unwrap(),
            &mut state,
            &at,
            &[],
            &chrono::Utc,
        )
        .unwrap();
    }
    let workspace = history::fingerprint(&(&source, "demo"));
    let session = history::fingerprint(&history::fingerprint(&(
        &source,
        ["demo", "session", "agents", "tool"],
    )));
    let parent = history::fingerprint(&history::fingerprint(&(&source, ["demo", "session"])));
    let db = history::reader(&cursor).unwrap().unwrap();
    let values = db
        .prepare("SELECT project,project_name,agent,session,parent,tokens FROM usage ORDER BY time")
        .unwrap()
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, Option<String>>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, i64>(5)?,
            ))
        })
        .unwrap()
        .collect::<rusqlite::Result<Vec<_>>>()
        .unwrap();
    assert_eq!(
        values,
        vec![
            (
                history::fingerprint(&("kimi-workspace", &workspace)),
                None,
                "subagent".into(),
                session.clone(),
                parent.clone(),
                8
            ),
            (
                history::fingerprint(&("cwd", "d:/demo/example")),
                Some("Example".into()),
                super::super::dimensions::agent_id("kimi", "worker-37").unwrap(),
                session,
                parent,
                4
            ),
        ]
    );
    drop(db);
    std::fs::remove_dir_all(root).unwrap();
}
