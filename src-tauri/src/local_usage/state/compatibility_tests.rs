use super::*;
use std::fs;

struct Temp(std::path::PathBuf);

impl Temp {
    fn new() -> Self {
        let dir = std::env::temp_dir().join(format!("kcb-cursor-{}", uuid::Uuid::new_v4()));
        fs::create_dir(&dir).unwrap();
        Self(dir.join("scan-state.json"))
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        fs::remove_dir_all(self.0.parent().unwrap()).unwrap();
    }
}

// Preserve the prior wire contract independently of the production loader.
fn original(bytes: &[u8]) -> ScanState {
    let parsed = std::str::from_utf8(bytes)
        .ok()
        .and_then(|text| serde_json::from_str::<serde_json::Value>(text).ok())
        .filter(|value| value.get("buckets").is_some())
        .and_then(|value| serde_json::from_value::<ScanState>(value).ok())
        .filter(|state| state.version == 20);
    parsed.unwrap_or_else(fresh_state)
}

fn compare(file: &Path, bytes: &[u8]) -> ScanState {
    // Exercise the same input on both sides of the small-file cutoff.
    if bytes.len() <= 4096 {
        let mut padded = vec![b' '; 4097];
        padded.extend_from_slice(bytes);
        compare(file, &padded);
    }
    fs::write(file, bytes).unwrap();
    let state = load_state(file);
    let expected = original(bytes);
    assert_eq!(
        serde_json::to_value(&state).unwrap(),
        serde_json::to_value(&expected).unwrap(),
        "wire: {}",
        String::from_utf8_lossy(bytes)
    );
    assert_eq!(fs::read(file).unwrap(), bytes);
    state
}

#[test]
fn required_buckets_version_root_and_numeric_legacy_cursors() {
    assert_eq!(STATE_VERSION, 20);
    let file = Temp::new();
    assert!(load_state(&file.0).files.is_empty());
    for invalid in [
        r#"{"version":20,"files":{"f":8}}"#,
        r#"{"version":20,"files":{"f":8},"buckets":null}"#,
        r#"{"version":20,"files":{"f":8},"buckets":[]}"#,
        r#"{"version":20,"buckets":{},"files":{"f":-1}}"#,
        r#"{"version":20,"buckets":{},"files":{"f":18446744073709551616}}"#,
        r#"{"version":20,"buckets":{},"files":{"f":1.2}}"#,
        r#"{"version":20,"buckets":{},"files":{"f":{"kind":"other"}}}"#,
        r#"{"version":19,"buckets":{},"files":{"f":8}}"#,
        r#"{"version":21,"buckets":{},"files":{"f":8}}"#,
        r#"{"buckets":{},"files":{"f":8}}"#,
        r#"{"version":20,"buckets":{},"files":{"f":8}} {}"#,
        r#"[20,null,0,null,{"f":8},{},{}]"#,
    ] {
        assert!(compare(&file.0, invalid.as_bytes()).files.is_empty());
    }
    let wire = r#" {"files":{"旧":18446744073709551615,"offset":{"offset":13,
        "kind":"codex","ident":{"volume":5,"index":40,"head_len":10,"head":11},
        "prefix_hash":44,"anchor":7}},"origins":{"旧":"D:/synthetic"},
        "version":20,"buckets":{"u":{"events":9}},"future":{"tags":["ok",null]}}"#;
    let s = compare(&file.0, wire.as_bytes());
    assert_eq!(s.files["旧"], FileCursor::legacy(u64::MAX));
    assert_eq!(s.files["offset"].ident.strong(), Some((40, 5)));
    assert_eq!(s.files["offset"].kind, LogKind::Codex);
    assert_eq!(s.buckets["u"].events, 9);
}

#[test]
fn last_duplicate_wins_even_after_an_earlier_type_error() {
    let file = Temp::new();
    for wire in [
        r#"{"version":19,"version":20,"buckets":{},"files":{"f":17}}"#,
        r#"{"version":20,"buckets":null,"buckets":{},"files":{"f":17}}"#,
        r#"{"version":20,"buckets":{},"files":false,"files":{"f":17}}"#,
        r#"{"version":20,"buckets":{},"files":{"f":-1,"f":17}}"#,
        r#"{"version":20,"buckets":{},"files":{"f":5,"\u0066":17}}"#,
        r#"{"version":20,"buckets":{},"files":{"f":{"offset":1,"offset":17}}}"#,
        r#"{"version":20,"buckets":{},"files":{"f":{"offset":17,"ident":{"head":1,"head":2}}}}"#,
        r#"{"version":20,"buckets":{"a":{"events":3,"events":8}},"files":{"f":17}}"#,
    ] {
        assert_eq!(compare(&file.0, wire.as_bytes()).files["f"].offset, 17);
    }
    for invalid in [
        r#"{"version":20,"version":19,"buckets":{},"files":{"f":17}}"#,
        r#"{"version":20,"buckets":{},"buckets":null,"files":{"f":17}}"#,
        r#"{"version":20,"buckets":{},"files":{"f":17,"f":"bad"}}"#,
    ] {
        assert!(compare(&file.0, invalid.as_bytes()).files.is_empty());
    }
}

#[test]
fn corrupt_or_truncated_values_never_keep_trusted_offsets() {
    let file = Temp::new();
    let valid = br#"{"version":20,"buckets":{},"files":{"f":17}}"#;
    for end in 0..valid.len() {
        assert!(compare(&file.0, &valid[..end]).files.is_empty());
    }
    let mut bad = valid.to_vec();
    bad[3] = 0xff;
    assert!(compare(&file.0, &bad).files.is_empty());
    for invalid in [
        r#""\uDFFF""#.to_owned(),
        "1e5000".into(),
        format!("{}0{}", "[".repeat(140), "]".repeat(140)),
    ] {
        for wire in [
            format!(r#"{{"version":20,"buckets":{{}},"files":{{"f":17}},"extra":{invalid}}}"#),
            format!(
                r#"{{"version":20,"buckets":{{}},"files":{{"f":{{"offset":17,"extra":{invalid}}}}}}}"#
            ),
        ] {
            assert!(compare(&file.0, wire.as_bytes()).files.is_empty());
        }
    }
}

#[test]
fn failed_save_preserves_previous_offsets_and_allows_retry() {
    let file = Temp::new();
    let mut state = fresh_state();
    state.files.insert("f".into(), FileCursor::legacy(51));
    save_state(&file.0, &state).unwrap();
    let original = fs::read(&file.0).unwrap();
    let temp = file.0.with_extension("json.tmp");
    fs::create_dir(&temp).unwrap();
    state.files.get_mut("f").unwrap().offset = 75;
    assert!(save_state(&file.0, &state).is_err());
    assert_eq!(original, fs::read(&file.0).unwrap());
    fs::remove_dir(&temp).unwrap();
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        let lock = fs::OpenOptions::new()
            .read(true)
            .share_mode(1)
            .open(&file.0)
            .unwrap();
        assert!(save_state(&file.0, &state).is_err());
        assert_eq!(load_state(&file.0).files["f"].offset, 51);
        drop(lock);
    }
    save_state(&file.0, &state).unwrap();
    assert_eq!(load_state(&file.0).files["f"].offset, 75);
    assert!(!temp.exists());
}
