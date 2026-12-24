//! v1.12.0 → 现行版本的升级回归：老用户升级后数据一样不少。
//!
//! 样本在 tests/fixtures/upgrade/v1.12.0/，形状取自 v1.12.0 实际写出的
//! settings.json / cache-<id>.json / history-<id>.json / scan-state.json 的**键名与类型**
//! （2026-12 核对本机 v1.12.0 落盘文件，不含任何真实值），按同一形状换上合成数值：
//! 缓存没有 `monthly_fetched_at`，scan-state 是 `version: 6` + `路径 → 裸偏移数字`。
//! DPAPI 密文与 Windows 凭据槽位不能跨机器 / 跨用户搬运，由测试当场按 v1.12.0 的写法生成
//! （OAuth = JSON → UTF-8 → DPAPI(CurrentUser)；槽位 = `{种类}/{账号id}`）。
//!
//! 只走库的公开接口（真实启动路径用的就是这些函数）；每个测试各用一套隔离的
//! KIMICODEBAR_CONFIG_DIR / KIMICODEBAR_KEYRING_SERVICE / KIMICODEBAR_WSL_ROOT，
//! 绝不读改 %APPDATA%\KimiCodeBar 与真实凭据管理器。

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

use kimicodebar::creds::{self, CredentialKind};
use kimicodebar::history::{HistoryPoint, HistoryStore};
use kimicodebar::kimi::dpapi;
use kimicodebar::kimi::oauth::{self, Credentials};
use kimicodebar::local_usage::{self, ScanStatus};
use kimicodebar::migrate::migrate_legacy_to_accounts;
use kimicodebar::storage::{self, load_cache, load_settings, save_cache};
use serde_json::Value;

const OAUTH: &str = "22222222-2222-4222-8222-222222222222";
const KIMI_KEY: &str = "11111111-1111-4111-8111-111111111111";
const DEEPSEEK: &str = "33333333-3333-4333-8333-333333333333";
const GLM_TEAM: &str = "44444444-4444-4444-8444-444444444444";
const LEGACY: &str = "55555555-5555-4555-8555-555555555555";
/// settings.json 里的账号顺序（面板页顺序 = 这个顺序，与 id 字典序无关）
const ACCOUNT_ORDER: [&str; 5] = [OAUTH, KIMI_KEY, DEEPSEEK, GLM_TEAM, LEGACY];

fn fixture_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/upgrade/v1.12.0")
}

fn fixture_json(name: &str) -> Value {
    let path = fixture_dir().join(name);
    let text = fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("读取升级样本失败 {}: {e}", path.display()));
    serde_json::from_str(&text)
        .unwrap_or_else(|e| panic!("升级样本不是合法 JSON {}: {e}", path.display()))
}

/// 凭证逐字段比对（Credentials 不实现 PartialEq：统一折成 JSON 再比）
fn credentials_json(creds: &Credentials) -> Value {
    serde_json::to_value(creds).unwrap()
}

// 环境变量是进程级全局状态：本测试二进制内的各测试串行（各自一套隔离目录与服务名）
static ENV_LOCK: Mutex<()> = Mutex::new(());

/// 一套隔离环境：持有锁期间 KIMICODEBAR_* 三个变量都指向本测试专属的位置。
/// 离开作用域时先清掉本测试写进隔离服务的凭据槽位，再删临时目录
struct Isolated {
    _guard: MutexGuard<'static, ()>,
    dir: PathBuf,
}

impl Isolated {
    fn new(tag: &str) -> Self {
        let guard = ENV_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("upgrade-v1120-{tag}"));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        std::env::set_var("KIMICODEBAR_CONFIG_DIR", &dir);
        std::env::set_var(
            "KIMICODEBAR_KEYRING_SERVICE",
            format!("KimiCodeBar-test-upgrade-{tag}"),
        );
        std::env::set_var("KIMICODEBAR_WSL_ROOT", dir.join("wsl-not-installed"));
        Self { _guard: guard, dir }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.join(name)
    }

    /// 把一份样本原样拷进隔离配置目录
    fn copy_fixture(&self, name: &str) -> PathBuf {
        let to = self.path(name);
        fs::copy(fixture_dir().join(name), &to).unwrap();
        to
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

/// 目录快照：文件名 → 字节（核对「升级读取不改动任何既有文件」）
fn snapshot(dir: &Path) -> Vec<(String, Vec<u8>)> {
    let mut entries: Vec<(String, Vec<u8>)> = fs::read_dir(dir)
        .unwrap()
        .map(|entry| {
            let entry = entry.unwrap();
            let bytes = fs::read(entry.path()).unwrap();
            (entry.file_name().to_string_lossy().into_owned(), bytes)
        })
        .collect();
    entries.sort_by(|a, b| a.0.cmp(&b.0));
    entries
}

/// 按 v1.12.0 的写法生成 OAuth 凭证文件：JSON → UTF-8 → DPAPI(CurrentUser) 密文
/// （明文样本是 tests/fixtures 下的 .plaintext.json，值都是不可用的占位串）
fn write_oauth_credentials_the_v1120_way(iso: &Isolated, account_id: &str) -> Credentials {
    let plain = fixture_dir().join("credentials-{OAUTH}.plaintext.json".replace("{OAUTH}", OAUTH));
    let json = fs::read_to_string(&plain).unwrap();
    let blob = dpapi::protect(json.as_bytes()).expect("DPAPI 加密失败");
    let path = iso.path(&format!("credentials-{account_id}.json"));
    fs::write(&path, blob).unwrap();
    serde_json::from_str(&json).unwrap()
}

#[test]
fn settings_accounts_and_preferences_survive() {
    let iso = Isolated::new("settings");
    iso.copy_fixture("settings.json");

    let settings = load_settings().expect("读取 v1.12.0 设置失败");

    // 账号 ID 与顺序原样保留（面板页顺序、keyring 槽位、文件名都按它索引）
    let ids: Vec<&str> = settings.accounts.iter().map(|a| a.id.as_str()).collect();
    assert_eq!(ids, ACCOUNT_ORDER);
    let by_id = |id: &str| settings.account(id).expect("账号丢失");
    assert_eq!(by_id(OAUTH).name, "工作号");
    assert_eq!(by_id(OAUTH).login_method.as_deref(), Some("oauth"));
    assert_eq!(by_id(KIMI_KEY).login_method.as_deref(), Some("api_key"));
    assert_eq!(by_id(DEEPSEEK).provider, "deepseek");
    assert_eq!(
        by_id(GLM_TEAM).glm_team_params(),
        Some(("org-upgrade-sample", "proj-upgrade-sample"))
    );
    // 没有 login_method 键的老账号：按「未显式选择」读回；provider 缺省键的默认值是 Kimi
    let legacy = by_id(LEGACY);
    assert_eq!(legacy.login_method, None);
    assert_eq!(legacy.provider, "kimi");
    assert!(!legacy.glm_team);

    // 整份设置读回后与样本逐键相等：没有丢字段，也没有多出字段
    assert_eq!(
        serde_json::to_value(&settings).unwrap(),
        fixture_json("settings.json"),
        "v1.12.0 的设置读回后必须逐键一致"
    );
    assert_eq!(settings.extra_scan_dirs, ["D:\\UpgradeSample\\logs"]);
    assert_eq!(settings.refresh_interval_secs(), 300);
}

#[test]
fn older_settings_without_optional_keys_still_load_with_clamps() {
    // 比 v1.12.0 更早的设置文件：账号没有 provider / login_method 键，全局设置只有少数几项，
    // 且手改越界的值读回时钳回合法区间
    let iso = Isolated::new("older-settings");
    fs::write(
        iso.path("settings.json"),
        r#"{
  "accounts": [{"id": "66666666-6666-4666-8666-666666666666", "name": "最早的老号"}],
  "refresh_interval_min": 999,
  "warn_threshold_pct": 0,
  "deepseek_warn_threshold": -5,
  "widget_opacity": 7
}"#,
    )
    .unwrap();

    let settings = load_settings().unwrap();
    assert_eq!(settings.accounts.len(), 1);
    let account = settings
        .account("66666666-6666-4666-8666-666666666666")
        .unwrap();
    assert_eq!(account.name, "最早的老号");
    assert_eq!(
        account.provider, "kimi",
        "没有 provider 键的账号一律按 Kimi"
    );
    assert_eq!(account.login_method, None);
    assert_eq!(
        settings.refresh_interval_min,
        storage::MAX_REFRESH_INTERVAL_MIN
    );
    assert_eq!(settings.warn_threshold_pct, 1.0);
    assert_eq!(settings.deepseek_warn_threshold, 0.0);
    assert_eq!(settings.widget_opacity, 1.0);
    assert!(settings.extra_scan_dirs.is_empty());
    assert!(!settings.autostart);
}

#[test]
fn caches_load_intact_without_monthly_time_and_stay_readable_by_v1120() {
    let iso = Isolated::new("cache");
    for (id, name) in [
        (OAUTH, "cache-22222222-2222-4222-8222-222222222222.json"),
        (KIMI_KEY, "cache-11111111-1111-4111-8111-111111111111.json"),
        (DEEPSEEK, "cache-33333333-3333-4333-8333-333333333333.json"),
        (GLM_TEAM, "cache-44444444-4444-4444-8444-444444444444.json"),
        (LEGACY, "cache-55555555-5555-4555-8555-555555555555.json"),
    ] {
        iso.copy_fixture(name);
        let fixture = fixture_json(name);
        let cache = load_cache(id).unwrap_or_else(|| panic!("v1.12.0 缓存读不回：{name}"));

        // 额度 / 余额 / 月度 / 加油包 / 过期标记逐键保留
        assert_eq!(serde_json::to_value(&cache).unwrap(), fixture, "{name}");
        // v1.12.0 没记月度成功时间：读回是「未知」，不能拿配额的 fetched_at 冒充
        assert_eq!(cache.monthly_fetched_at, None, "{name}");
        assert_eq!(
            cache.fetched_at,
            fixture["fetched_at"].as_i64().unwrap(),
            "{name}"
        );

        // 新版本回写后文件与 v1.12.0 样本逐键相同：旧版程序回滚读取也不报错
        save_cache(id, &cache).unwrap();
        let rewritten: Value =
            serde_json::from_str(&fs::read_to_string(iso.path(name)).unwrap()).unwrap();
        assert_eq!(
            rewritten, fixture,
            "{name} 回写后不得新增 v1.12.0 读不了的键"
        );
        let reloaded = load_cache(id).expect("回写后读不回");
        assert_eq!(serde_json::to_value(&reloaded).unwrap(), fixture, "{name}");
    }

    let kimi = load_cache(KIMI_KEY).unwrap();
    assert_eq!(kimi.quota.weekly.as_ref().unwrap().remaining, 900_000.0);
    assert_eq!(kimi.quota.membership_level.as_deref(), Some("PRO"));
    assert_eq!(kimi.monthly.as_ref().unwrap().total_pct, 16.12);
    assert!(!kimi.monthly_expired);
    let deepseek = load_cache(DEEPSEEK).unwrap();
    assert_eq!(
        deepseek.deepseek_balance.as_ref().unwrap().total_balance,
        88.8
    );
    assert_eq!(
        deepseek
            .deepseek_balance
            .as_ref()
            .unwrap()
            .total_balance_reported,
        Some(true)
    );
    // 月度登录态过期标记保留：启动预热据此恢复「网页登录态已过期」提示
    let legacy = load_cache(LEGACY).unwrap();
    assert!(legacy.monthly_expired);
    assert_eq!(legacy.quota.weekly.as_ref().unwrap().remaining, 50_000.0);
}

#[test]
fn history_points_survive_and_keep_appending() {
    let iso = Isolated::new("history");
    iso.copy_fixture("history-11111111-1111-4111-8111-111111111111.json");
    iso.copy_fixture("history-22222222-2222-4222-8222-222222222222.json");

    for (id, name, expected_len) in [
        (
            OAUTH,
            "history-22222222-2222-4222-8222-222222222222.json",
            5,
        ),
        (
            KIMI_KEY,
            "history-11111111-1111-4111-8111-111111111111.json",
            3,
        ),
    ] {
        let fixture = fixture_json(name);
        let store = HistoryStore::load(id);
        assert_eq!(store.points().len(), expected_len, "{name}");
        // 时间戳与各窗口百分比（含缺失窗口）逐点保留
        assert_eq!(serde_json::to_value(&store).unwrap(), fixture, "{name}");
    }
    // 没有历史文件的账号读回空存储，不报错
    assert!(HistoryStore::load(DEEPSEEK).points().is_empty());

    // 升级后继续采样：历史只保留最近 7 天（v1.12.0 起的既有规则）——样本里的 7 月旧点
    // 在第一次追加时按窗口裁掉，新点保留
    let now = chrono::Utc::now().timestamp();
    let mut store = HistoryStore::load(OAUTH);
    store.append(point(now - 600, Some(70.0), None, Some(16.5)));
    store.save(OAUTH).unwrap();
    let reloaded = HistoryStore::load(OAUTH);
    assert_eq!(reloaded.points().len(), 1);
    assert_eq!(reloaded.points()[0].t, now - 600);
    assert_eq!(reloaded.points()[0].monthly, Some(16.5));

    // 老用户的近期历史（把同一份样本整体平移到「最近 6 小时」，放到另一个没有历史的账号下）：
    // 旧点原样保留、新点接在后面
    let shifted = shift_history(
        &fixture_json("history-22222222-2222-4222-8222-222222222222.json"),
        now - 6 * 3600,
    );
    fs::write(
        iso.path(&format!("history-{GLM_TEAM}.json")),
        serde_json::to_vec_pretty(&shifted).unwrap(),
    )
    .unwrap();
    let mut store = HistoryStore::load(GLM_TEAM);
    assert_eq!(store.points().len(), 5);
    let last_old = store.points()[4].t;
    assert_eq!(last_old, now - 6 * 3600);
    store.append(point(now - 300, Some(70.0), None, Some(16.5)));
    store.save(GLM_TEAM).unwrap();
    let reloaded = HistoryStore::load(GLM_TEAM);
    assert_eq!(reloaded.points().len(), 6);
    assert_eq!(reloaded.points()[0].t, last_old - 4 * 3600);
    assert_eq!(reloaded.points()[4].t, last_old);
    assert_eq!(reloaded.points()[4].five_hour, None);
    assert_eq!(reloaded.points()[5].t, now - 300);
    assert_eq!(reloaded.points()[5].monthly, Some(16.5));
}

/// 一条历史采样点
fn point(
    t: i64,
    weekly: Option<f64>,
    five_hour: Option<f64>,
    monthly: Option<f64>,
) -> HistoryPoint {
    HistoryPoint {
        t,
        weekly,
        five_hour,
        monthly,
    }
}

/// 把历史样本的采样点整体平移，使最后一点落在 `last_t`（样本是静态文件，真实时间在走）
fn shift_history(fixture: &Value, last_t: i64) -> Value {
    let points = fixture["points"].as_array().unwrap();
    let max_t = points
        .iter()
        .map(|p| p["t"].as_i64().unwrap())
        .max()
        .unwrap();
    let mut shifted = fixture.clone();
    for point in shifted["points"].as_array_mut().unwrap() {
        let t = point["t"].as_i64().unwrap();
        point["t"] = Value::from(t + (last_t - max_t));
    }
    shifted
}

#[test]
fn oauth_credentials_load_from_v1120_ciphertext_and_legacy_plaintext() {
    let iso = Isolated::new("oauth");

    // v1.12.0 形态：DPAPI 密文（账号 id 后缀文件）
    let written = write_oauth_credentials_the_v1120_way(&iso, OAUTH);
    assert!(
        !oauth::is_expiring_soon(&written, 300),
        "样本不得触发联网续期"
    );
    let loaded = oauth::load_credentials(OAUTH)
        .expect("读取 v1.12.0 OAuth 凭证失败")
        .expect("v1.12.0 OAuth 凭证读不回");
    assert_eq!(
        credentials_json(&loaded),
        fixture_json(&format!("credentials-{OAUTH}.plaintext.json"))
    );
    assert_eq!(loaded.access_token, written.access_token);
    assert_eq!(loaded.refresh_token, written.refresh_token);
    assert_eq!(loaded.expires_at, Some(4102444800));
    assert_eq!(loaded.scope.as_deref(), Some("kimi-code"));
    assert_eq!(loaded.token_type.as_deref(), Some("Bearer"));

    // 更早版本的明文 JSON：读得出，并且原地升级成密文（不再以明文留在磁盘上）
    let plain_path = iso.copy_fixture(&format!("credentials-{OAUTH}.plaintext.json"));
    let cred_path = iso.path(&format!("credentials-{LEGACY}.json"));
    fs::rename(&plain_path, &cred_path).unwrap();
    let plaintext = fs::read_to_string(&cred_path).unwrap();
    let upgraded = oauth::load_credentials(LEGACY)
        .expect("读取明文 OAuth 凭证失败")
        .expect("明文 OAuth 凭证读不回");
    assert_eq!(credentials_json(&upgraded), credentials_json(&written));
    let after = fs::read(&cred_path).unwrap();
    assert_ne!(
        String::from_utf8_lossy(&after),
        plaintext,
        "明文凭证读回后必须原地重写为密文"
    );
    let decrypted = dpapi::unprotect(&after).expect("重写后应是 DPAPI 密文");
    let round_trip: Credentials = serde_json::from_slice(&decrypted).unwrap();
    assert_eq!(credentials_json(&round_trip), credentials_json(&written));

    // 没有凭证文件的账号：None，不报错
    assert!(oauth::load_credentials(KIMI_KEY).unwrap().is_none());
}

#[test]
#[allow(clippy::disallowed_methods)]
fn keyring_slots_written_the_v1120_way_still_resolve_the_active_token() {
    let iso = Isolated::new("keyring");
    let service = std::env::var("KIMICODEBAR_KEYRING_SERVICE").unwrap();
    let settings = {
        iso.copy_fixture("settings.json");
        load_settings().unwrap()
    };
    let account = |id: &str| settings.account(id).unwrap().clone();

    // 按 v1.12.0 的槽位命名直接写进隔离服务（不经由现行 creds::save_*）：
    // `{api_key | web_token | web_refresh_token | api_key_extra}/<账号id>`
    let slot = |name: &str, value: &str| {
        keyring::Entry::new(&service, name)
            .unwrap()
            .set_password(value)
            .expect("写入隔离凭据槽位失败");
    };
    slot(
        &format!("api_key/{KIMI_KEY}"),
        "UPGRADE-SAMPLE-API-KEY-NOT-A-REAL-CREDENTIAL",
    );
    slot(
        &format!("web_token/{KIMI_KEY}"),
        "UPGRADE-SAMPLE-WEB-TOKEN-NOT-A-REAL-CREDENTIAL",
    );
    slot(
        &format!("web_refresh_token/{KIMI_KEY}"),
        "UPGRADE-SAMPLE-REFRESH-NOT-A-REAL-CREDENTIAL",
    );
    slot(
        &format!("api_key_extra/{KIMI_KEY}"),
        r#"["UPGRADE-SAMPLE-EXTRA-KEY-1","UPGRADE-SAMPLE-EXTRA-KEY-2"]"#,
    );
    // OAuth 账号：只有凭证文件、没有 API Key 槽位
    let oauth_creds = write_oauth_credentials_the_v1120_way(&iso, OAUTH);

    // 取 token 的唯一入口按账号登录方式各取各的，互不串号
    assert_eq!(
        creds::load_api_key(KIMI_KEY).unwrap().as_deref(),
        Some("UPGRADE-SAMPLE-API-KEY-NOT-A-REAL-CREDENTIAL")
    );
    assert_eq!(
        creds::load_web_token(KIMI_KEY).unwrap().as_deref(),
        Some("UPGRADE-SAMPLE-WEB-TOKEN-NOT-A-REAL-CREDENTIAL")
    );
    assert_eq!(
        creds::load_web_refresh_token(KIMI_KEY).unwrap().as_deref(),
        Some("UPGRADE-SAMPLE-REFRESH-NOT-A-REAL-CREDENTIAL")
    );
    assert_eq!(
        creds::load_api_key_extra(KIMI_KEY).unwrap(),
        ["UPGRADE-SAMPLE-EXTRA-KEY-1", "UPGRADE-SAMPLE-EXTRA-KEY-2"]
    );
    assert_eq!(creds::load_api_key(OAUTH).unwrap(), None);

    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let (kind, token) = rt
        .block_on(creds::get_active_token(&account(OAUTH)))
        .unwrap()
        .expect("OAuth 账号应取到凭证文件里的 token");
    assert_eq!(kind, CredentialKind::OAuth);
    assert_eq!(token, oauth_creds.access_token);
    let (kind, token) = rt
        .block_on(creds::get_active_token(&account(KIMI_KEY)))
        .unwrap()
        .expect("API Key 账号应取到槽位里的 key");
    assert_eq!(kind, CredentialKind::ApiKey);
    assert_eq!(token, "UPGRADE-SAMPLE-API-KEY-NOT-A-REAL-CREDENTIAL");
    // 未配置任何凭证的账号：None（由上层提示去配置），不报错
    assert_eq!(
        rt.block_on(creds::get_active_token(&account(GLM_TEAM)))
            .unwrap(),
        None
    );
}

#[test]
fn scan_state_v6_ledger_is_discarded_not_trusted() {
    let iso = Isolated::new("scan-state");
    iso.copy_fixture("scan-state.json");

    // 升级后首次打开健康页（还没扫描）：v6 账本里的幽灵合计与文件游标一个都不能带出来
    let health = local_usage::health();
    assert_eq!(health.state, ScanStatus::Never);
    assert_eq!(
        health.first_scan_at, None,
        "v6 没有「账本建立时间」，不得编造"
    );
    assert_eq!(health.files_total, 0, "v6 的裸偏移游标不得被当成已跟踪文件");
    let unassigned = &health.unassigned;
    assert_eq!(unassigned.retained_tokens, 0);
    assert_eq!(unassigned.today_tokens, 0);
    assert_eq!(unassigned.week_tokens, 0);
    assert_eq!(unassigned.events, 0);
    assert_eq!(unassigned.period_start_date, None);
    assert!(!unassigned.measured, "v6 账本已丢弃：0 不是实测值");
    assert_eq!(health.lines_total.usage, 0);
    assert!(health.unrecognized_total.is_empty());
    assert!(health.sources.is_empty());
    // v6 状态整体丢弃（连同它的「上次扫描时间」）：健康页如实显示「未扫描」，
    // 等新一轮按新规则重扫完成后再报时间，不拿旧账本的时间充数
    assert_eq!(health.last_scan_at, None);
}

#[test]
fn startup_migration_is_a_noop_and_touches_no_file() {
    let iso = Isolated::new("startup");
    for name in [
        "settings.json",
        "cache-22222222-2222-4222-8222-222222222222.json",
        "cache-11111111-1111-4111-8111-111111111111.json",
        "cache-33333333-3333-4333-8333-333333333333.json",
        "cache-44444444-4444-4444-8444-444444444444.json",
        "cache-55555555-5555-4555-8555-555555555555.json",
        "history-11111111-1111-4111-8111-111111111111.json",
        "history-22222222-2222-4222-8222-222222222222.json",
        "scan-state.json",
    ] {
        iso.copy_fixture(name);
    }
    write_oauth_credentials_the_v1120_way(&iso, OAUTH);
    let before = snapshot(&iso.dir);

    // main() 第一行的迁移：已是多账号的 v1.12.0 用户无事可做，一个文件都不动
    assert_eq!(migrate_legacy_to_accounts(), Ok(false));
    assert_eq!(snapshot(&iso.dir), before, "迁移不得改动任何既有文件");

    // 迁移之后各路读取照常拿得到数据
    let settings = load_settings().unwrap();
    let ids: Vec<&str> = settings.accounts.iter().map(|a| a.id.as_str()).collect();
    assert_eq!(ids, ACCOUNT_ORDER);
    for id in [OAUTH, KIMI_KEY, DEEPSEEK, GLM_TEAM, LEGACY] {
        assert!(load_cache(id).is_some(), "{id} 的缓存丢失");
    }
    assert!(oauth::load_credentials(OAUTH).unwrap().is_some());
    assert_eq!(HistoryStore::load(KIMI_KEY).points().len(), 3);
    assert_eq!(local_usage::health().state, ScanStatus::Never);
}
