//! 真实 `kimicodebar` 二进制的升级兼容与隔离 CLI 验收（不启动 GUI、不触网、不碰生产数据）。
//! 直接运行 Cargo 构建出的 `CARGO_BIN_EXE_kimicodebar`，核对 `--statusline` 兼容出口与
//! `--status` 在 v1.12.0 配置 + 隔离凭据槽位下的退出码、JSON 契约与文件零改动。

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::{Mutex, MutexGuard};

use kimicodebar::creds;
use serde_json::Value;

const KIMI_KEY: &str = "11111111-1111-4111-8111-111111111111";
const ACCOUNT_ORDER: [&str; 5] = [
    "22222222-2222-4222-8222-222222222222",
    KIMI_KEY,
    "33333333-3333-4333-8333-333333333333",
    "44444444-4444-4444-8444-444444444444",
    "55555555-5555-4555-8555-555555555555",
];
const FIXTURE_FILES: [&str; 10] = [
    "settings.json",
    "cache-11111111-1111-4111-8111-111111111111.json",
    "cache-22222222-2222-4222-8222-222222222222.json",
    "cache-33333333-3333-4333-8333-333333333333.json",
    "cache-44444444-4444-4444-8444-444444444444.json",
    "cache-55555555-5555-4555-8555-555555555555.json",
    "history-11111111-1111-4111-8111-111111111111.json",
    "history-22222222-2222-4222-8222-222222222222.json",
    "scan-state.json",
    "credentials-22222222-2222-4222-8222-222222222222.plaintext.json",
];

static ENV_LOCK: Mutex<()> = Mutex::new(());

struct Isolated {
    _guard: MutexGuard<'static, ()>,
    dir: PathBuf,
    service: String,
}

impl Isolated {
    fn new(tag: &str) -> Self {
        let guard = ENV_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("exe-cli-{tag}"));
        let _ = fs::remove_dir_all(&dir);
        for sub in ["config", "home", "wsl", "appdata"] {
            fs::create_dir_all(dir.join(sub)).unwrap();
        }
        for name in FIXTURE_FILES {
            fs::copy(
                Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("tests/fixtures/upgrade/v1.12.0")
                    .join(name),
                dir.join("config").join(name),
            )
            .unwrap();
        }
        let service = format!("KimiCodeBar-test-exe-cli-{tag}");
        Self {
            _guard: guard,
            dir,
            service,
        }
    }

    fn run(&self, args: &[&str], extra_env: &[(&str, &str)]) -> Output {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_kimicodebar"));
        cmd.args(args)
            .env("KIMICODEBAR_CONFIG_DIR", self.dir.join("config"))
            .env("KIMICODEBAR_KEYRING_SERVICE", &self.service)
            .env("KIMICODEBAR_WSL_ROOT", self.dir.join("wsl"))
            .env("USERPROFILE", self.dir.join("home"))
            .env("HOME", self.dir.join("home"))
            .env("APPDATA", self.dir.join("appdata"))
            // 死代理：任何外网请求立即本地失败，绝不触达真实接口
            .env("HTTP_PROXY", "http://127.0.0.1:9")
            .env("HTTPS_PROXY", "http://127.0.0.1:9")
            .env("ALL_PROXY", "http://127.0.0.1:9")
            .env_remove("KIMI_API_KEY")
            .env_remove("RUST_LOG");
        for (key, value) in extra_env {
            cmd.env(key, value);
        }
        cmd.output().expect("启动 kimicodebar 二进制失败")
    }

    fn assert_fixtures_untouched(&self) {
        for name in FIXTURE_FILES {
            let original = fs::read(
                Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("tests/fixtures/upgrade/v1.12.0")
                    .join(name),
            )
            .unwrap();
            let current = fs::read(self.dir.join("config").join(name)).unwrap();
            assert_eq!(current, original, "CLI 路径不得改动 v1.12.0 文件 {name}");
        }
    }
}

impl Drop for Isolated {
    fn drop(&mut self) {
        for id in ACCOUNT_ORDER {
            for clear in [
                creds::clear_api_key,
                creds::clear_web_token,
                creds::clear_web_refresh_token,
                creds::clear_api_key_extra,
            ] {
                let _ = clear(id);
            }
        }
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn stderr_json(output: &Output) -> Value {
    let text = String::from_utf8(output.stderr.clone()).expect("stderr 应为 UTF-8");
    serde_json::from_str(&text).unwrap_or_else(|e| panic!("stderr 不是合法 JSON: {e}: {text}"))
}

#[test]
fn statusline_exits_3_silently_and_preserves_v1120_files() {
    let iso = Isolated::new("statusline");
    let output = iso.run(&["--statusline"], &[]);
    assert_eq!(output.status.code(), Some(3));
    assert!(output.stdout.is_empty(), "stdout 必须为空");
    assert!(output.stderr.is_empty(), "stderr 必须为空");
    iso.assert_fixtures_untouched();
}

#[test]
fn status_cli_migrates_v1120_oauth_and_keeps_files_intact() {
    let iso = Isolated::new("status");
    // ① 未配置任何凭证：退出码 2，JSON 错误走 stderr
    let no_cred = iso.run(&["--status"], &[]);
    assert_eq!(no_cred.status.code(), Some(2));
    assert!(no_cred.stdout.is_empty());
    let err = stderr_json(&no_cred);
    assert_eq!(err["ok"], Value::Bool(false));

    // ② 环境变量提供合成 key + 死代理：退出码 1（网络错误，而非无凭证）
    let env_key = iso.run(
        &["--status"],
        &[("KIMI_API_KEY", "sk-kimi-cli-env-dummy-0001")],
    );
    assert_eq!(env_key.status.code(), Some(1));
    assert!(env_key.stdout.is_empty());
    assert_eq!(stderr_json(&env_key)["ok"], Value::Bool(false));

    // ③ 第一个账号（工作号，OAuth）放入 v1.12.0 明文凭证文件：真实二进制应读出并原地升级为
    // DPAPI 密文，再带该 token 走网络（死代理 → 退出码 1 而非 2）
    let oauth_path = iso
        .dir
        .join("config")
        .join(format!("credentials-{}.json", ACCOUNT_ORDER[0]));
    fs::copy(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/upgrade/v1.12.0")
            .join(format!("credentials-{}.plaintext.json", ACCOUNT_ORDER[0])),
        &oauth_path,
    )
    .unwrap();
    let oauth_key = iso.run(&["--status"], &[]);
    assert_eq!(oauth_key.status.code(), Some(1));
    assert!(oauth_key.stdout.is_empty());
    assert_eq!(stderr_json(&oauth_key)["ok"], Value::Bool(false));
    let migrated = fs::read(&oauth_path).unwrap();
    assert!(
        serde_json::from_slice::<Value>(&migrated).is_err(),
        "真实二进制读取后应把明文 OAuth 凭证升级为 DPAPI 密文"
    );
    assert!(!String::from_utf8_lossy(&migrated).contains("access_token"));

    iso.assert_fixtures_untouched();
}
