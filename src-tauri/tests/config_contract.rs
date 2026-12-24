use serde_json::Value;

#[test]
fn windows_runtime_features_are_explicit() {
    let manifest: toml::Table = toml::from_str(include_str!("../Cargo.toml")).unwrap();
    for (dependency, feature) in [("keyring", "windows-native"), ("reqwest", "system-proxy")] {
        let features = manifest["dependencies"][dependency]["features"]
            .as_array()
            .unwrap();
        assert!(
            features.iter().any(|item| item.as_str() == Some(feature)),
            "{dependency} requires {feature}"
        );
    }
}

#[test]
fn default_capability_covers_configured_windows() {
    let config: Value = serde_json::from_str(include_str!("../tauri.conf.json")).unwrap();
    let cap: Value = serde_json::from_str(include_str!("../capabilities/default.json")).unwrap();
    let windows = cap["windows"].as_array().unwrap();
    for window in config["app"]["windows"].as_array().unwrap() {
        assert!(windows.contains(&window["label"]), "{}", window["label"]);
    }
}
