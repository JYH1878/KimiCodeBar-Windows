use super::history::HistoryPoint;
use tauri::ipc::{InvokeResponseBody, IpcResponse};

fn history_body(
    points: Vec<HistoryPoint>,
    format: Option<&str>,
) -> tauri::Result<InvokeResponseBody> {
    super::packed_rows::reply(
        points.into_iter().map(Into::into).collect(),
        format,
        Vec::new(),
    )
}

fn read_file(raw: &[u8], format: Option<&str>) -> InvokeResponseBody {
    use super::tests::{cleanup_extra_key_env, setup_extra_key_env, EXTRA_KEY_ENV_LOCK};

    let _guard = EXTRA_KEY_ENV_LOCK.lock().unwrap();
    let (dir, service) = setup_extra_key_env(vec![]);
    std::fs::write(dir.join("history-fixture.json"), raw).unwrap();
    let result = super::get_usage_history("fixture".into(), format.map(str::to_owned));
    cleanup_extra_key_env(&dir, &service, &[]);
    result.unwrap().body().unwrap()
}

#[test]
fn sparse_reply_releases_spare_capacity_before_handoff() {
    let points: Vec<_> = (0..4000)
        .map(|i| serde_json::json!({"t": 1_790_000_000_i64 + i * 60}))
        .collect();
    let raw = serde_json::to_vec_pretty(&serde_json::json!({"points": points})).unwrap();
    let InvokeResponseBody::Json(body) = read_file(&raw, Some("f64le-v1")) else {
        panic!("expected the smaller JSON");
    };
    assert_eq!(body, serde_json::to_string(&points).unwrap());
    println!("JSON={} capacity={}", body.len(), body.capacity());
    assert!(body.capacity() < body.len() + 32);
}

#[test]
fn history_file_preserves_stable_order_and_exact_timestamps_before_transport() {
    let file = br#"{"other":"ignored","points":[
        {"t":9007199254740993,"weekly":1,"five_hour":2,"monthly":3},
        {"t":9007199254740992,"weekly":-0.0,"five_hour":null,"monthly":4},
        {"t":9007199254740993,"weekly":5,"five_hour":6,"monthly":7}
    ]}"#;
    let InvokeResponseBody::Json(body) = read_file(file, None) else {
        panic!("legacy callers expect JSON");
    };
    let points: Vec<HistoryPoint> = serde_json::from_str(&body).unwrap();
    assert_eq!(points.len(), 3);
    assert_eq!(points[0].t, 9_007_199_254_740_992);
    assert_eq!(points[1].t, 9_007_199_254_740_993);
    assert_eq!(points[2].t, 9_007_199_254_740_993);
    assert_eq!(points[0].weekly.unwrap().to_bits(), (-0.0f64).to_bits());
    assert_eq!(points[0].five_hour, None);
    assert_eq!(points[1].weekly, Some(1.0));
    assert_eq!(points[2].weekly, Some(5.0));
    let InvokeResponseBody::Raw(bytes) = read_file(file, Some("f64le-v1")) else {
        panic!("expected binary history");
    };
    assert_eq!(bytes.len(), 3 * 32);
    for (row, point) in bytes.chunks_exact(32).zip(points) {
        assert_eq!(&row[..8], &(point.t as f64).to_le_bytes());
        assert_eq!(&row[8..16], &point.weekly.unwrap().to_le_bytes());
    }
}

#[test]
fn history_file_cannot_expose_unknown_fields_or_partial_input() {
    for input in [
        br#"{"points":[{"t":1,"weekly":3}],"secret":"x"}"#.as_slice(),
        b"{\"points\":[{\"t\":1}],\"unknown\":\"\xff\"}",
        br#"{"points":[{"t":1},{"t":2,"weekly":"bad"}]}"#,
        br#"{"points":[{"t":1}],"points":[]}"#,
    ] {
        let InvokeResponseBody::Json(text) = read_file(input, None) else {
            panic!("expected JSON");
        };
        if input.starts_with(br#"{"points":[{"t":1,"weekly":3}"#) {
            assert_eq!(text, r#"[{"t":1,"weekly":3.0}]"#);
        } else {
            assert_eq!(text, "[]");
            let InvokeResponseBody::Raw(raw) = read_file(input, Some("f64le-v1")) else {
                panic!("expected empty binary response");
            };
            assert!(raw.is_empty());
        }
    }
}

fn samples(count: usize) -> Vec<HistoryPoint> {
    (0..count)
        .map(|i| HistoryPoint {
            t: 1_790_000_000 + (i as i64 / 2) * 60,
            weekly: (i % 3 != 0).then_some(i as f64 / 77.),
            five_hour: Some(if i == 0 { -0. } else { i as f64 / 23. }),
            monthly: (i % 2 == 0).then_some(0.),
        })
        .collect()
}

#[test]
fn unversioned_history_keeps_the_original_json() {
    for format in [None, Some("future")] {
        let points = samples(144);
        let expected = serde_json::to_string(&points).unwrap();
        let InvokeResponseBody::Json(text) = history_body(points, format).unwrap() else {
            panic!("unexpected format");
        };
        assert_eq!(text, expected);
    }
}

#[test]
fn sparse_histories_do_not_send_padding_larger_than_the_original_body() {
    for count in [144, 4000] {
        for mask in 0..8 {
            let points: Vec<_> = (0..count)
                .map(|i| HistoryPoint {
                    t: 1_790_000_000 + i * 60,
                    weekly: (mask & 1 != 0).then_some(0.),
                    five_hour: (mask & 2 != 0).then_some(0.),
                    monthly: (mask & 4 != 0).then_some(0.),
                })
                .collect();
            let expected = serde_json::to_string(&points).unwrap();
            let reply = history_body(points, Some("f64le-v1")).unwrap();
            let size = match reply {
                InvokeResponseBody::Json(body) => {
                    assert_eq!(body, expected);
                    body.len()
                }
                InvokeResponseBody::Raw(bytes) => bytes.len(),
            };
            println!(
                "n={count} fields={mask} JSON={} reply={size}",
                expected.len()
            );
            assert!(size <= expected.len());
        }
    }
}

#[test]
fn replacement_flag_is_a_one_time_event_and_never_a_saved_preference() {
    let settings = super::AppSettings::from(kimicodebar::storage::Settings {
        background_image: Some("background.png".into()),
        ..Default::default()
    });
    let plain = serde_json::to_value(&settings).unwrap();
    let mut event = serde_json::to_value(super::BackgroundUpload {
        settings,
        background_replaced: true,
    })
    .unwrap();
    assert_eq!(event["background_image"], "background.png");
    assert_eq!(event["background_replaced"], true);
    event.as_object_mut().unwrap().remove("background_replaced");
    assert_eq!(event, plain);
}

#[test]
fn packed_history_matches_every_number_tie_missing_value_and_zero() {
    for n in [0, 1, 144, 4000] {
        let points = samples(n);
        let json = serde_json::to_vec(&points).unwrap();
        let reply = history_body(points.clone(), Some("f64le-v1")).unwrap();
        let size = match &reply {
            InvokeResponseBody::Json(text) => text.len(),
            InvokeResponseBody::Raw(bytes) => bytes.len(),
        };
        println!("rows={n} JSON={} reply={size}", json.len());
        if n > 1 {
            assert!(size < json.len());
        }
        let InvokeResponseBody::Raw(bytes) = reply else {
            panic!("expected binary history");
        };
        assert_eq!(bytes.len(), n * 32);
        for (row, p) in bytes.chunks_exact(32).zip(points) {
            let expected = [Some(p.t as f64), p.weekly, p.five_hour, p.monthly];
            for (word, value) in row.chunks_exact(8).zip(expected) {
                let number = f64::from_le_bytes(word.try_into().unwrap());
                match value {
                    None => assert!(number.is_nan()),
                    Some(v) => assert_eq!(number.to_bits(), v.to_bits()),
                }
            }
        }
    }
}
