use super::*;

// Compare with the pre-optimization object decoder, independently of the
// visitor used for typed cursor reads. Include the awkward case where a bad
// value appears first but a later duplicate supplies the accepted value.
fn reference(input: &str) -> Option<ScanState> {
    let value = serde_json::from_str::<serde_json::Value>(input).ok()?;
    value.get("buckets")?;
    serde_json::from_value::<ScanState>(value)
        .ok()
        .filter(|s| s.version == STATE_VERSION)
}

#[test]
fn both_sides_of_the_old_size_cutoff_preserve_integer_types_and_duplicate_keys() {
    let root = std::env::temp_dir().join(format!("kcb-state-shapes-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir(&root).unwrap();
    let path = root.join("scan-state.json");
    for raw in [
        "0",
        "-0",
        "-1",
        "1",
        "1.0",
        "1e0",
        "1.00000000000000000001",
        "1e-500",
        "9007199254740993",
        "9223372036854775807",
        "-9223372036854775808",
        "18446744073709551615",
        "18446744073709551616",
        "1.7976931348623157e308",
        "1e500",
        "null",
        "true",
        r#""17""#,
        r#""\ud83e\udedd""#,
        r#""\udfff""#,
        "[]",
        "[1,2]",
        "{}",
        r#"{"offset":9,"kind":"codex"}"#,
    ] {
        let patterns = [
            r#"{"version":20,"buckets":{},"files":{"f":$}}"#,
            r#"{"version":19,"version":20,"buckets":{},"files":{"f":$}}"#,
            r#"{"version":20,"buckets":{},"files":{"f":$,"\u0066":18446744073709551615}}"#,
            r#"{"version":20,"buckets":{},"files":{"f":{"anchor":9,"anchor":$}}}"#,
            r#"{"version":20,"buckets":{"e":{"events":2,"events":$}}}"#,
            r#"{"version":20,"buckets":{},"history_generation":0,"history_generation":$}"#,
            r#"{"version":20,"buckets":{},"last_scan_at":$,"files":{"f":17}}"#,
            r#"{"version":20,"buckets":{},"kimi_models":{"f":$,"f":"demo"},"origins":{"\u03c0":"local"}}"#,
            r#"{"version":20,"buckets":{},"future":$,"buckets":{}}"#,
            r#"{"version":20,"buckets":{},"requests":{"k":$}}"#,
            r#"{"version":20,"buckets":{},"codex_totals":{"f":{"cache_write":$}}}"#,
        ];
        for pattern in patterns {
            let input = pattern.replace('$', raw);
            let expected = serde_json::to_value(reference(&input)).unwrap();
            for text in [
                input.clone(),
                format!("{input:>4096}"),
                format!("{input:>4097}"),
            ] {
                std::fs::write(&path, &text).unwrap();
                let got = serde_json::to_value(read_state(&path)).unwrap();
                assert_eq!(got, expected, "len {} input {input}", text.len());
            }
        }
    }
    std::fs::remove_dir_all(root).unwrap();
}
