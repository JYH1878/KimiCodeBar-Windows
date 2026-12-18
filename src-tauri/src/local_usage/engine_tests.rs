//! v1.13.0 扫描引擎的新行为样本：重入单航班、阻塞来源隔离、未识别日志口径、
//! 版本升级重扫、内容认领、健康快照。期望值同样由样本逐事件推得。

use std::sync::atomic::Ordering;
use std::sync::Arc;

use super::engine;
use super::health::scan_state_of;
use super::isolate::{self, Isolated};
use super::kinds;
use super::lines::UnrecognizedKind;
use super::state::{fresh_state, load_state, save_state, FileCursor, STATE_VERSION};
use super::tail;
use super::test_support::{FRESH_SCAN_ACTIVE, FRESH_SCAN_PEAK};
use super::*;
use crate::TEST_ENV_LOCK as ENV_LOCK;

fn tz8() -> chrono::FixedOffset {
    chrono::FixedOffset::east_opt(8 * 3600).unwrap()
}

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("kimicodebar-eng-{tag}-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// 固定「现在」：2026-07-27 12:00:00 +08:00
fn now_ms() -> i64 {
    DateTime::parse_from_rfc3339("2026-07-27T12:00:00+08:00")
        .unwrap()
        .timestamp_millis()
}

fn at(rfc3339: &str) -> i64 {
    DateTime::parse_from_rfc3339(rfc3339)
        .unwrap()
        .timestamp_millis()
}

/// usage.record：tokens 恰为 `tokens`
fn ev(ts_ms: i64, tokens: u64) -> String {
    format!(
        r#"{{"type":"usage.record","model":"kimi-code/k3","usage":{{"inputOther":{tokens},"output":0,"inputCacheRead":0,"inputCacheCreation":0}},"usageScope":"turn","time":{ts_ms}}}"#
    )
}

fn lines_of(items: &[String]) -> String {
    let mut text = items.join("\n");
    text.push('\n');
    text
}

fn write_lines(path: &Path, items: &[String]) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, lines_of(items)).unwrap();
}

fn append_lines(path: &Path, items: &[String]) {
    use std::io::Write;
    let mut file = std::fs::OpenOptions::new().append(true).open(path).unwrap();
    file.write_all(lines_of(items).as_bytes()).unwrap();
}

fn wire_path(sessions: &Path, agent: &str) -> PathBuf {
    sessions
        .join("wd_x")
        .join("session_y")
        .join("agents")
        .join(agent)
        .join("wire.jsonl")
}

fn unassigned(view: &ScanView) -> u64 {
    view.for_account(UNASSIGNED_BUCKET).today_tokens
}

fn scan_kimi(sessions: &Path, state_path: &Path) -> ScanView {
    engine::scan_full(
        &[(sessions.to_path_buf(), Attribution::default())],
        &HarnessInput::default(),
        state_path,
        now_ms(),
        &tz8(),
    )
}

/// 环境隔离：伪造 USERPROFILE / 配置目录 / WSL 根，调用方负责清环境变量
fn isolate_env(home: &Path, config: &Path) {
    *SCAN_CACHE.lock().unwrap() = None;
    std::env::set_var("USERPROFILE", home);
    std::env::set_var("KIMICODEBAR_CONFIG_DIR", config);
    std::env::set_var("KIMICODEBAR_WSL_ROOT", home.join("no-wsl"));
    std::env::remove_var("KIMI_SECONDARY_MODEL");
}

fn restore_env() {
    *SCAN_CACHE.lock().unwrap() = None;
    std::env::remove_var("USERPROFILE");
    std::env::remove_var("KIMICODEBAR_CONFIG_DIR");
    std::env::remove_var("KIMICODEBAR_WSL_ROOT");
}

fn write_settings(config: &Path, extra_scan_dirs: Vec<String>) {
    std::fs::create_dir_all(config).unwrap();
    let settings = crate::storage::Settings {
        extra_scan_dirs,
        ..Default::default()
    };
    std::fs::write(
        config.join("settings.json"),
        serde_json::to_string(&settings).unwrap(),
    )
    .unwrap();
}

fn extra_source(view: &ScanView) -> LocalSourceHealth {
    view.health
        .sources
        .iter()
        .find(|source| source.kind == kinds::EXTRA_DIR)
        .cloned()
        .expect("应有额外目录来源项")
}

// ---------------------------------------------------------------------------
// 续读判定（纯函数边界）
// ---------------------------------------------------------------------------

#[test]
fn resume_decision_boundaries() {
    use tail::{resume_decision, Resume};
    // 偏移为 0 / 文件比偏移短（截断）：从头读，身份与锚点都说不上话
    assert_eq!(resume_decision(0, 100, true, true), Resume::StartOver);
    assert_eq!(resume_decision(50, 49, true, true), Resume::StartOver);
    // 长度恰等于偏移：进入验证（不算截断）
    assert_eq!(resume_decision(50, 50, true, true), Resume::Continue);
    // 身份与锚点都一致才直接续读
    assert_eq!(resume_decision(50, 80, true, true), Resume::Continue);
    assert_eq!(resume_decision(50, 80, true, false), Resume::VerifyPrefix);
    assert_eq!(resume_decision(50, 80, false, true), Resume::VerifyPrefix);
    assert_eq!(resume_decision(50, 80, false, false), Resume::VerifyPrefix);
}

#[test]
fn path_key_normalizes_without_case_folding() {
    // verbatim 前缀去掉，UNC 前缀还原
    assert_eq!(
        tail::path_key(Path::new(r"\\?\C:\a\b.jsonl")),
        r"C:\a\b.jsonl"
    );
    assert_eq!(
        tail::path_key(Path::new(r"\\?\UNC\srv\share\a\wire.jsonl")),
        r"\\srv\share\a\wire.jsonl"
    );
    // 分隔符统一、重复分隔符折叠、结尾分隔符去掉；UNC 开头的双反斜杠保留
    assert_eq!(tail::path_key(Path::new("C:/a//b/")), r"C:\a\b");
    assert_eq!(
        tail::path_key(Path::new(r"\\srv\share\a")),
        r"\\srv\share\a"
    );
    // 不做大小写折叠：WSL 侧 Linux 路径大小写敏感（盘符路径的大小写变体由文件身份去重）
    assert_eq!(
        tail::path_key(Path::new(r"\\wsl.localhost\Ubuntu\Home\U")),
        r"\\wsl.localhost\Ubuntu\Home\U"
    );
}

#[test]
fn publish_gate_rejects_stale_generation() {
    assert!(should_publish(7, 7));
    // 迟到的旧一轮（期间已有新一轮）：不得覆盖缓存
    assert!(!should_publish(6, 7));
}

#[test]
fn scan_status_reflects_degraded_sources() {
    let mut sources = vec![LocalSourceHealth::new(kinds::KIMI_CLI, 1, SourceState::Ok)];
    assert_eq!(scan_state_of(&sources), ScanStatus::Ok);
    // 有来源超时 / 不可达 / 读失败：整轮不完整
    sources.push(LocalSourceHealth::new(
        kinds::EXTRA_DIR,
        1,
        SourceState::Timeout,
    ));
    assert_eq!(scan_state_of(&sources), ScanStatus::Partial);
    sources[1].state = SourceState::Ok;
    sources[0].files_failed = 1;
    assert_eq!(scan_state_of(&sources), ScanStatus::Partial);
    // 没有任何来源扫到文件
    let empty = vec![
        LocalSourceHealth::new(kinds::KIMI_CLI, 1, SourceState::NotFound),
        LocalSourceHealth::new(kinds::EXTRA_DIR, 1, SourceState::NotConfigured),
    ];
    assert_eq!(scan_state_of(&empty), ScanStatus::Empty);
}

// ---------------------------------------------------------------------------
// 重入：整轮扫描单航班
// ---------------------------------------------------------------------------

/// 并发调用 scan()：只允许一轮全量扫描，其余调用排队后命中缓存。
/// v1.12.0 的节流判断与全量扫描之间不持锁，先发后至的那轮还会覆盖缓存。
#[test]
fn concurrent_scan_calls_are_serialized() {
    let _guard = ENV_LOCK.lock().unwrap();
    let home = temp_dir("reentry-home");
    let config = temp_dir("reentry-conf");
    isolate_env(&home, &config);
    let kimi_home = home.join(".kimi-code");
    std::fs::create_dir_all(kimi_home.join("sessions")).unwrap();
    std::fs::write(kimi_home.join("config.toml"), "").unwrap();
    let now = chrono::Local::now().timestamp_millis();
    write_lines(
        &wire_path(&kimi_home.join("sessions"), "main"),
        &[ev(now, 100)],
    );

    let seq_before = SCAN_SEQ.load(Ordering::SeqCst);
    FRESH_SCAN_PEAK.store(0, Ordering::SeqCst);
    let barrier = Arc::new(std::sync::Barrier::new(4));
    let handles: Vec<_> = (0..4)
        .map(|_| {
            let barrier = barrier.clone();
            std::thread::spawn(move || {
                barrier.wait();
                crate::local_usage::scan()
            })
        })
        .collect();
    let views: Vec<ScanView> = handles.into_iter().map(|h| h.join().unwrap()).collect();

    assert_eq!(
        FRESH_SCAN_PEAK.load(Ordering::SeqCst),
        1,
        "同一时刻只能有一轮全量扫描"
    );
    assert_eq!(FRESH_SCAN_ACTIVE.load(Ordering::SeqCst), 0);
    assert_eq!(
        SCAN_SEQ.load(Ordering::SeqCst) - seq_before,
        1,
        "四个并发调用只应触发一轮全量扫描"
    );
    // 排队的调用拿到的是同一轮的完整结果
    for view in &views {
        assert_eq!(unassigned(view), 100);
    }
    assert!(!crate::local_usage::scan_in_flight());

    restore_env();
    let _ = std::fs::remove_dir_all(&home);
    let _ = std::fs::remove_dir_all(&config);
}

// ---------------------------------------------------------------------------
// 阻塞来源隔离：时间预算 + 同标签单飞 + 迟到结果丢弃
// ---------------------------------------------------------------------------

/// 测试便捷：启动并最多等 `budget`（= scan_fresh 里 start + wait_until 的两步，
/// 区别只是截止时间各算各的）
fn run_isolated<T: Send + 'static>(
    label: &str,
    budget: std::time::Duration,
    job: impl FnOnce() -> T + Send + 'static,
) -> Result<Isolated<T>, isolate::StartError> {
    isolate::start(label, job).map(|pending| pending.wait_until(std::time::Instant::now() + budget))
}

#[test]
fn isolated_job_finishes_within_budget() {
    assert_eq!(
        run_isolated("engine-test-done", std::time::Duration::from_secs(2), || 42),
        Ok(Isolated::Done(42))
    );
}

/// 超预算：本轮拿不到结果；同标签任务还在途时不再启动新任务（不积压）；
/// 迟到的线程结束后标签释放，可以再次启动。迟到的结果没有任何接收方——直接丢弃。
#[test]
fn isolated_job_timeout_does_not_accumulate() {
    let label = format!("engine-test-slow-{}", uuid::Uuid::new_v4());
    let started = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let budget = std::time::Duration::from_millis(30);

    let counter = started.clone();
    let first = run_isolated(&label, budget, move || {
        counter.fetch_add(1, Ordering::SeqCst);
        std::thread::sleep(std::time::Duration::from_millis(600));
        "late"
    });
    assert_eq!(first, Ok(Isolated::TimedOut));
    assert_eq!(started.load(Ordering::SeqCst), 1);

    // 在途：再调用不启动新任务
    let counter = started.clone();
    let second = run_isolated(&label, budget, move || {
        counter.fetch_add(1, Ordering::SeqCst);
        "second"
    });
    assert_eq!(second, Err(isolate::StartError::AlreadyRunning));
    assert_eq!(
        started.load(Ordering::SeqCst),
        1,
        "在途期间不得启动第二个任务"
    );

    // 迟到线程结束 → 标签释放 → 可再次启动，且拿到的是新任务的结果
    std::thread::sleep(std::time::Duration::from_millis(900));
    let counter = started.clone();
    let third = run_isolated(&label, std::time::Duration::from_secs(2), move || {
        counter.fetch_add(1, Ordering::SeqCst);
        "third"
    });
    assert_eq!(third, Ok(Isolated::Done("third")));
    assert_eq!(started.load(Ordering::SeqCst), 2);
}

/// 任务 panic：本轮按无结果处理，标签不被永久占死
#[test]
fn isolated_job_panic_releases_label() {
    let label = format!("engine-test-panic-{}", uuid::Uuid::new_v4());
    let outcome = run_isolated::<()>(&label, std::time::Duration::from_secs(2), || {
        panic!("engine-test controlled panic")
    });
    assert_eq!(outcome, Ok(Isolated::TimedOut));
    assert_eq!(
        run_isolated(&label, std::time::Duration::from_secs(2), || 7),
        Ok(Isolated::Done(7))
    );
}

/// 多个来源同时启动、共用一个截止时间（生产路径 scan_fresh 的用法）：
/// 总等待 ≈ 一个预算，不随来源个数累加；快的照常拿到结果，卡住的到点放弃等待。
/// v1.12.0 逐个阻塞，10 个不可达目录最坏要等 10 遍
#[test]
fn isolated_sources_share_one_deadline_instead_of_queueing() {
    let tag = uuid::Uuid::new_v4();
    let budget = std::time::Duration::from_millis(500);
    let deadline = std::time::Instant::now() + budget;
    let mut pending = Vec::new();
    for index in 0..3usize {
        pending.push((
            index,
            isolate::start(&format!("engine-test-deadline-{tag}-{index}"), move || {
                std::thread::sleep(std::time::Duration::from_millis(150));
                index * 11
            })
            .unwrap(),
        ));
    }
    // 第四个卡死（远超预算）
    let stuck = isolate::start::<()>(&format!("engine-test-deadline-{tag}-stuck"), || {
        std::thread::sleep(std::time::Duration::from_secs(2))
    })
    .unwrap();

    let started = std::time::Instant::now();
    for (index, job) in pending {
        assert_eq!(job.wait_until(deadline), Isolated::Done(index * 11));
    }
    assert_eq!(stuck.wait_until(deadline), Isolated::TimedOut);
    let elapsed = started.elapsed();
    assert!(
        elapsed >= budget && elapsed < budget * 2,
        "整轮只等一个预算：实测 {elapsed:?}"
    );
    // 卡住的线程仍占着标签：同标签不重复启动，别的标签不受影响
    assert_eq!(
        isolate::start::<()>(&format!("engine-test-deadline-{tag}-stuck"), || {}).err(),
        Some(isolate::StartError::AlreadyRunning)
    );
    let other = isolate::start(&format!("engine-test-deadline-{tag}-other"), || 11usize).unwrap();
    assert_eq!(
        other.wait_until(std::time::Instant::now() + std::time::Duration::from_secs(2)),
        Isolated::Done(11)
    );
}

/// 不可达的额外目录：按 unreachable 上报，其前缀下既有游标原样保留（WSL 抖动同规则）。
#[test]
fn unreachable_extra_dir_reported_and_cursors_kept() {
    let _guard = ENV_LOCK.lock().unwrap();
    let home = temp_dir("extra-unreach-home");
    let config = temp_dir("extra-unreach-conf");
    let missing = home.join("missing-share");
    isolate_env(&home, &config);
    write_settings(&config, vec![missing.to_string_lossy().into_owned()]);
    // 预置一条该 root 前缀下的游标（模拟上次可达时扫过的文件）
    let ghost = missing.join("sessions").join("wd").join("wire.jsonl");
    let ghost_key = tail::path_key(&ghost);
    let state_path = config.join("scan-state.json");
    let mut seeded = fresh_state();
    seeded
        .files
        .insert(ghost_key.clone(), FileCursor::legacy(10));
    save_state(&state_path, &seeded).unwrap();

    let view = scan_fresh(now_ms(), &tz8());
    let source = extra_source(&view);
    assert_eq!(source.state, SourceState::Unreachable);
    assert_eq!(source.ordinal, 1);
    assert!(
        load_state(&state_path).files.contains_key(&ghost_key),
        "不可达 root 下的游标必须保留"
    );

    restore_env();
    let _ = std::fs::remove_dir_all(&home);
    let _ = std::fs::remove_dir_all(&config);
}

/// 卡住的额外目录（上一轮线程仍占着标签）：本轮按 timeout 上报、不等待、游标不动；
/// 卡住解除后下一轮从旧游标续扫，账面只增加真正的新事件。
#[test]
fn stuck_extra_dir_times_out_without_blocking_other_sources() {
    let _guard = ENV_LOCK.lock().unwrap();
    let home = temp_dir("extra-stuck-home");
    let config = temp_dir("extra-stuck-conf");
    isolate_env(&home, &config);
    let kimi_home = home.join(".kimi-code");
    std::fs::create_dir_all(kimi_home.join("sessions")).unwrap();
    std::fs::write(kimi_home.join("config.toml"), "").unwrap();
    write_lines(
        &wire_path(&kimi_home.join("sessions"), "main"),
        &[ev(at("2026-07-27T09:00:00+08:00"), 10)],
    );
    // 「远程」home：不带 .kimi-code 前缀，只能走额外目录通道
    let remote = home.join("remote-home");
    std::fs::create_dir_all(remote.join("sessions")).unwrap();
    std::fs::write(remote.join("config.toml"), "").unwrap();
    let remote_wire = remote
        .join("sessions")
        .join("wd")
        .join("session")
        .join("agents")
        .join("main")
        .join("wire.jsonl");
    write_lines(&remote_wire, &[ev(at("2026-07-27T09:30:00+08:00"), 100)]);
    write_settings(&config, vec![remote.to_string_lossy().into_owned()]);
    let state_path = config.join("scan-state.json");

    // 第一轮：可达，正常入账（本机 10 + 远程 100）
    let view = scan_fresh(now_ms(), &tz8());
    assert_eq!(unassigned(&view), 110);
    assert_eq!(extra_source(&view).state, SourceState::Ok);
    let cursor_before = load_state(&state_path)
        .files
        .get(&tail::path_key(&remote_wire))
        .copied()
        .expect("远程文件应有游标");
    assert!(cursor_before.is_verifiable());

    // 远程文件新增一条事件；同时占住该目录的隔离标签（模拟线程卡死未归）
    append_lines(&remote_wire, &[ev(at("2026-07-27T10:30:00+08:00"), 200)]);
    let label = format!("{}:{}", kinds::EXTRA_DIR, tail::path_key(&remote));
    let held = run_isolated::<()>(&label, std::time::Duration::from_millis(20), || {
        std::thread::sleep(std::time::Duration::from_millis(700));
    });
    assert_eq!(held, Ok(Isolated::TimedOut));

    // 第二轮：本机来源照常出数、远程按超时上报、不等待
    append_lines(
        &wire_path(&kimi_home.join("sessions"), "main"),
        &[ev(at("2026-07-27T09:45:00+08:00"), 5)],
    );
    let started = std::time::Instant::now();
    let view = scan_fresh(now_ms(), &tz8());
    assert!(
        started.elapsed() < std::time::Duration::from_millis(500),
        "卡住的来源不得拖住本轮扫描"
    );
    assert_eq!(unassigned(&view), 115, "本机新事件入账，远程新事件本轮不读");
    let source = extra_source(&view);
    assert_eq!(source.state, SourceState::Timeout);
    assert_eq!(view.health.state, ScanStatus::Partial);
    assert!(
        !view.health.unassigned.measured,
        "来源不完整时未归属的数字不可信"
    );
    // 覆盖标记随每份账号统计下发：来源不完整时 0 不能当实测零显示
    assert_eq!(view.for_account(UNASSIGNED_BUCKET).measured, Some(false));
    assert_eq!(view.for_account("some-account").measured, Some(false));
    // 远程游标一字未动
    assert_eq!(
        load_state(&state_path)
            .files
            .get(&tail::path_key(&remote_wire)),
        Some(&cursor_before)
    );

    // 连续刷新不积压：卡住期间再连跑几轮，该来源的在飞任务数不增长、每轮都不等待
    let stuck = isolate::in_flight_count_matching(&label);
    assert_eq!(stuck, 1, "卡住的线程占着该来源的标签");
    for _ in 0..3 {
        let started = std::time::Instant::now();
        let view = scan_fresh(now_ms(), &tz8());
        assert!(started.elapsed() < std::time::Duration::from_millis(500));
        assert_eq!(extra_source(&view).state, SourceState::Timeout);
    }
    assert_eq!(
        isolate::in_flight_count_matching(&label),
        stuck,
        "连续刷新不得积压阻塞任务"
    );

    // 卡住解除后的下一轮：从旧游标续扫，只增加远程新事件（迟到线程的结果已丢弃，不重复计）
    std::thread::sleep(std::time::Duration::from_millis(900));
    let view = scan_fresh(now_ms(), &tz8());
    assert_eq!(extra_source(&view).state, SourceState::Ok);
    assert_eq!(view.health.state, ScanStatus::Ok);
    assert!(view.health.unassigned.measured);
    assert_eq!(view.for_account(UNASSIGNED_BUCKET).measured, Some(true));
    assert_eq!(unassigned(&view), 315);
    let view = scan_fresh(now_ms(), &tz8());
    assert_eq!(unassigned(&view), 315, "恢复后不得重复计数");

    restore_env();
    let _ = std::fs::remove_dir_all(&home);
    let _ = std::fs::remove_dir_all(&config);
}

/// 额外目录填成本机 home 的同一目录：同一文件只记一次。
#[test]
fn extra_dir_duplicating_local_home_counted_once() {
    let _guard = ENV_LOCK.lock().unwrap();
    let home = temp_dir("extra-dup-home");
    let config = temp_dir("extra-dup-conf");
    isolate_env(&home, &config);
    let kimi_home = home.join(".kimi-code");
    std::fs::create_dir_all(kimi_home.join("sessions")).unwrap();
    std::fs::write(kimi_home.join("config.toml"), "").unwrap();
    write_lines(
        &wire_path(&kimi_home.join("sessions"), "main"),
        &[ev(at("2026-07-27T09:00:00+08:00"), 100)],
    );
    write_settings(&config, vec![kimi_home.to_string_lossy().into_owned()]);

    let view = scan_fresh(now_ms(), &tz8());
    assert_eq!(unassigned(&view), 100, "同一文件经两个来源只记一次");
    assert_eq!(view.health.state, ScanStatus::Ok);
    let view = scan_fresh(now_ms(), &tz8());
    assert_eq!(unassigned(&view), 100);

    restore_env();
    let _ = std::fs::remove_dir_all(&home);
    let _ = std::fs::remove_dir_all(&config);
}

// ---------------------------------------------------------------------------
// 行分类口径：普通非用量 / 未识别 / 残行
// ---------------------------------------------------------------------------

/// 每行恰好落进一个类别；未识别日志只记类别与条数。残行不计入任何类别，单独计。
#[test]
fn lines_are_classified_and_counted() {
    let dir = temp_dir("classify");
    let sessions = dir.join("sessions");
    let state = dir.join("config").join("scan-state.json");
    let file = wire_path(&sessions, "main");
    write_lines(
        &file,
        &[
            // 用量事件 ×2（同一内容出现两次 = 两条各自发生的记录）
            ev(at("2026-07-27T10:00:00+08:00"), 100),
            ev(at("2026-07-27T10:00:00+08:00"), 100),
            // 普通非用量事件
            r#"{"type":"llm.request","time":1}"#.to_string(),
            r#"{"type":"context.append_loop_event","event":{"type":"step.end","usage":{"output":1},"llmStreamDurationMs":0},"time":1}"#.to_string(),
            // 未识别：文件中间的坏行 / 缺时间 / 字段损坏
            "not json {".to_string(),
            r#"{"type":"usage.record","model":"m","usage":{"output":1}}"#.to_string(),
            r#"{"type":"usage.record","model":"m","usage":{"output":1},"time":"abc"}"#.to_string(),
        ],
    );

    let view = scan_kimi(&sessions, &state);
    assert_eq!(unassigned(&view), 200);
    let health = &view.health;
    assert_eq!(
        health.lines,
        LineCounts {
            usage: 2,
            non_usage: 2,
            unrecognized: 3,
            duplicates: 0
        }
    );
    assert_eq!(
        health.unrecognized,
        vec![
            KindCount {
                kind: UnrecognizedKind::InvalidJson.as_str().into(),
                count: 1
            },
            KindCount {
                kind: UnrecognizedKind::Malformed.as_str().into(),
                count: 1
            },
            KindCount {
                kind: UnrecognizedKind::MissingTime.as_str().into(),
                count: 1
            },
        ]
    );
    let source = &health.sources[0];
    assert_eq!(source.kind, kinds::KIMI_CLI);
    assert_eq!(source.state, SourceState::Ok);
    assert_eq!(source.files, 1);
    assert_eq!(source.partial_tails, 0);
    assert_eq!(source.unassigned_events, 2);
    assert_eq!(source.last_event_at, Some(at("2026-07-27T10:00:00+08:00")));
    assert_eq!(health.state, ScanStatus::Ok);

    // 无新增的一轮：本轮计数全 0，累计不变
    let view = scan_kimi(&sessions, &state);
    assert_eq!(view.health.lines, LineCounts::default());
    assert_eq!(view.health.lines_total, health.lines);
    assert_eq!(view.health.unrecognized_total, health.unrecognized);

    // 写入中的残行：不计入任何类别，文件计数里体现；写全后才计
    let full = ev(at("2026-07-27T10:30:00+08:00"), 50);
    let mut content = std::fs::read_to_string(&file).unwrap();
    content.push_str(&full[..full.len() / 2]);
    std::fs::write(&file, &content).unwrap();
    let view = scan_kimi(&sessions, &state);
    assert_eq!(unassigned(&view), 200);
    assert_eq!(view.health.sources[0].partial_tails, 1);
    assert_eq!(view.health.lines, LineCounts::default());
    append_lines(&file, &[full[full.len() / 2..].to_string()]);
    let view = scan_kimi(&sessions, &state);
    assert_eq!(unassigned(&view), 250);
    assert_eq!(view.health.sources[0].partial_tails, 0);
    assert_eq!(
        view.health.lines,
        LineCounts {
            usage: 1,
            non_usage: 0,
            unrecognized: 0,
            duplicates: 0
        }
    );

    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------
// 版本升级：旧派生索引整体丢弃后按现存文件准确重扫
// ---------------------------------------------------------------------------

/// v1.12.0 形状的 v6 账本（files 为「路径 → 裸偏移」、带改名轮转造成的虚高合计）
/// 必须整体丢弃：数字回到按现存文件全量重扫的精确值。
#[test]
fn v6_ledger_discarded_and_recounted_from_files() {
    let dir = temp_dir("v6-ledger");
    let sessions = dir.join("sessions");
    let state = dir.join("config").join("scan-state.json");
    let file = wire_path(&sessions, "main");
    write_lines(
        &file,
        &[
            ev(at("2026-07-27T10:00:00+08:00"), 100),
            ev(at("2026-07-27T09:00:00+08:00"), 200),
        ],
    );
    let key = tail::path_key(&file);
    let v6 = serde_json::json!({
        "version": 6,
        "last_scan_at": now_ms() / 1000,
        "files": { key.clone(): std::fs::metadata(&file).unwrap().len() },
        "buckets": {
            UNASSIGNED_BUCKET: {
                "by_date": { "2026-07-27": 999999 },
                "by_date_model": { "2026-07-27": { "kimi-code/k3": 999999 } },
                "last_event_at": at("2026-07-27T10:00:00+08:00"),
                "by_date_cache_read": {}, "by_date_input": {}, "step_samples": []
            }
        },
        "claude_ids": {}, "codex_models": {}, "codex_totals": {}, "kimi_models": { key.clone(): "kimi-code/k3" },
        "opencode": {}
    });
    std::fs::create_dir_all(state.parent().unwrap()).unwrap();
    std::fs::write(&state, serde_json::to_string(&v6).unwrap()).unwrap();

    let view = scan_kimi(&sessions, &state);
    assert_eq!(unassigned(&view), 300, "虚高合计必须丢弃、按现存文件重扫");
    let after = load_state(&state);
    assert_eq!(after.version, STATE_VERSION);
    assert_eq!(after.first_scan_at, Some(now_ms() / 1000));
    assert_eq!(
        after.buckets[UNASSIGNED_BUCKET].events, 2,
        "事件计数从重扫起算（旧账本没有这个口径）"
    );
    // 重扫后的健康快照带统计时段
    assert_eq!(view.health.first_scan_at, Some(now_ms() / 1000));
    assert_eq!(view.health.unassigned.events, 2);
    assert_eq!(
        view.health.unassigned.period_start_date.as_deref(),
        Some("2026-07-27")
    );
    assert!(view.health.unassigned.measured);
}

// ---------------------------------------------------------------------------
// 内容认领：复制出来的副本不重复计
// ---------------------------------------------------------------------------

/// 已计入文件被整份复制到新路径并在其后追加：副本的已计入前缀不再记一遍，
/// 只增量它自己的新事件。
#[test]
fn copied_file_adopts_cursor_for_identical_prefix() {
    let dir = temp_dir("copy-adopt");
    let sessions = dir.join("sessions");
    let state = dir.join("config").join("scan-state.json");
    let original = wire_path(&sessions, "main");
    write_lines(
        &original,
        &[
            ev(at("2026-07-27T09:00:00+08:00"), 100),
            ev(at("2026-07-27T09:10:00+08:00"), 200),
        ],
    );
    assert_eq!(unassigned(&scan_kimi(&sessions, &state)), 300);

    // 复制到另一个 agent 目录（新文件身份），并追加一条
    let copy = wire_path(&sessions, "agent-0");
    std::fs::create_dir_all(copy.parent().unwrap()).unwrap();
    std::fs::copy(&original, &copy).unwrap();
    append_lines(&copy, &[ev(at("2026-07-27T09:20:00+08:00"), 40)]);
    assert_eq!(
        unassigned(&scan_kimi(&sessions, &state)),
        340,
        "副本的已计入前缀不得重复计"
    );

    // 之后两个文件各自独立续读
    append_lines(&original, &[ev(at("2026-07-27T09:30:00+08:00"), 1)]);
    append_lines(&copy, &[ev(at("2026-07-27T09:40:00+08:00"), 2)]);
    assert_eq!(unassigned(&scan_kimi(&sessions, &state)), 343);
    assert_eq!(unassigned(&scan_kimi(&sessions, &state)), 343);
}

// ---------------------------------------------------------------------------
// 健康快照：未归属汇总与统计时段
// ---------------------------------------------------------------------------

#[test]
fn unassigned_summary_reports_windows_and_period() {
    let dir = temp_dir("unassigned-summary");
    let sessions = dir.join("sessions");
    let state = dir.join("config").join("scan-state.json");
    // 今日 100 / 3 天前 200 / 8 天前 400（8 天前在 7 天窗口外、30 天保留窗口内）
    write_lines(
        &wire_path(&sessions, "main"),
        &[
            ev(at("2026-07-27T10:00:00+08:00"), 100),
            ev(at("2026-07-24T10:00:00+08:00"), 200),
            ev(at("2026-07-19T10:00:00+08:00"), 400),
        ],
    );
    let view = scan_kimi(&sessions, &state);
    let summary = &view.health.unassigned;
    assert_eq!(summary.today_tokens, 100);
    assert_eq!(summary.week_tokens, 300);
    assert_eq!(summary.retained_tokens, 700);
    assert_eq!(summary.events, 3);
    assert_eq!(summary.period_start_date.as_deref(), Some("2026-07-19"));
    assert_eq!(summary.period_end_date, "2026-07-27");
    assert!(summary.measured);
    assert_eq!(view.health.files_total, 1);
    assert_eq!(
        (
            view.for_account(UNASSIGNED_BUCKET).measured,
            view.for_account("no-such-account").measured
        ),
        (Some(true), Some(true)),
        "覆盖完整的扫描：有桶与无桶账号的 0 都是实测零"
    );

    // 从未有过未归属记录：实测零（扫描覆盖完整）而不是未知
    let empty_dir = temp_dir("unassigned-none");
    let empty_sessions = empty_dir.join("sessions");
    std::fs::create_dir_all(&empty_sessions).unwrap();
    let empty_state = empty_dir.join("scan-state.json");
    let view = scan_kimi(&empty_sessions, &empty_state);
    let summary = &view.health.unassigned;
    assert_eq!(
        (
            summary.today_tokens,
            summary.week_tokens,
            summary.retained_tokens,
            summary.events
        ),
        (0, 0, 0, 0)
    );
    assert_eq!(summary.period_start_date, None);
    // 目录在但没有日志：来源 Empty、整轮 Empty——零仍是「确实没有」
    assert_eq!(view.health.sources[0].state, SourceState::Empty);
    assert_eq!(view.health.state, ScanStatus::Empty);
    assert!(summary.measured);
    // 无桶账号拿到空模板：今日 0 且覆盖完整 → 实测零；序列化后 measured=true
    let none = view.for_account("no-such-account");
    assert_eq!((none.today_tokens, none.measured), (0, Some(true)));
    let json = serde_json::to_value(&none).unwrap();
    assert_eq!(json["today_tokens"], 0);
    assert_eq!(json["measured"], true);

    // 从未完成过扫描的占位视图：measured 缺省（null），前端不得把 0 当实测零
    let never = ScanView::default().for_account("no-such-account");
    assert_eq!((never.today_tokens, never.measured), (0, None));
    assert!(
        serde_json::to_value(&never)
            .unwrap()
            .get("measured")
            .is_none(),
        "None 不下发字段"
    );
    assert_eq!(coverage_of(ScanStatus::Never), None);
    assert_eq!(coverage_of(ScanStatus::Partial), Some(false));
    assert_eq!(coverage_of(ScanStatus::Ok), Some(true));
    assert_eq!(coverage_of(ScanStatus::Empty), Some(true));

    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_dir_all(&empty_dir);
}

/// 进程启动后尚未扫过：健康快照由落盘账本拼出，状态 never、带重启前的时间
#[test]
fn persisted_health_before_first_scan_is_marked_never() {
    let dir = temp_dir("persisted-health");
    let sessions = dir.join("sessions");
    let state = dir.join("scan-state.json");
    write_lines(
        &wire_path(&sessions, "main"),
        &[ev(at("2026-07-27T10:00:00+08:00"), 100)],
    );
    scan_kimi(&sessions, &state);

    let health = engine::persisted_health(
        &state,
        chrono::NaiveDate::from_ymd_opt(2026, 7, 27).unwrap(),
    );
    assert_eq!(health.state, ScanStatus::Never);
    assert_eq!(health.last_scan_at, Some(now_ms() / 1000));
    assert_eq!(health.unassigned.today_tokens, 100);
    assert!(!health.unassigned.measured);
    assert_eq!(health.lines_total.usage, 1);
    assert!(health.sources.is_empty());
}

/// harness 来源状态：目录不在 = 未安装（not_found），目录在但无日志 = empty
#[test]
fn harness_sources_report_not_found_and_empty() {
    let dir = temp_dir("harness-health");
    let state = dir.join("config").join("scan-state.json");
    let absent = scan_full(&[], &HarnessInput::default(), &state, now_ms(), &tz8());
    let state_of = |kind: &str| {
        absent
            .health
            .sources
            .iter()
            .find(|source| source.kind == kind)
            .map(|source| source.state)
    };
    assert_eq!(state_of(kinds::CLAUDE_CODE), Some(SourceState::NotFound));
    assert_eq!(state_of(kinds::CODEX), Some(SourceState::NotFound));
    assert_eq!(state_of(kinds::ZCODE), Some(SourceState::NotFound));
    assert_eq!(state_of(kinds::OPENCODE), Some(SourceState::NotFound));
    assert_eq!(absent.health.state, ScanStatus::Empty);

    let home = temp_dir("harness-health-home");
    let claude = home.join(".claude");
    std::fs::create_dir_all(claude.join("projects").join("p")).unwrap();
    let harness = HarnessInput {
        claude_dir: Some(claude),
        ..HarnessInput::default()
    };
    let present = scan_full(&[], &harness, &state, now_ms(), &tz8());
    let claude_source = present
        .health
        .sources
        .iter()
        .find(|source| source.kind == kinds::CLAUDE_CODE)
        .unwrap();
    assert_eq!(claude_source.state, SourceState::Empty);

    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_dir_all(&home);
}

// ---- 前端契约样本：真实 serde 序列化，供 `npm test` 经真实 ipc.ts / 组件渲染路径消费 ----

/// `src/__fixtures__/local-scan.json` 的信封：几次真实扫描各自产出的健康快照与账号统计。
/// 数值全部来自真实扫描与真实类型，前端测试不手写这些形状
#[derive(serde::Serialize)]
struct ScanSamples {
    /// 固定「现在」（epoch 秒），与 now_ms() 一致：前端算「多久以前」用
    now: i64,
    /// 覆盖完整：0 是实测值
    coverage_ok: CoverageOk,
    /// 有来源读不到：数字只是下界
    partial: PartialCoverage,
}

#[derive(serde::Serialize)]
struct CoverageOk {
    health: ScanHealth,
    /// 今日有事件
    active_today: LocalUsageStats,
    /// 今日没有事件、昨天有：今日的 0 是实测值
    quiet_today: LocalUsageStats,
}

#[derive(serde::Serialize)]
struct PartialCoverage {
    health: ScanHealth,
    /// 今日的数字是下界（≥N）
    lower_bound: LocalUsageStats,
}

/// 追加一段不带换行的原始字节（造「写入中的残行」）
fn append_raw(path: &Path, text: &str) {
    use std::io::Write;
    let mut file = std::fs::OpenOptions::new().append(true).open(path).unwrap();
    file.write_all(text.as_bytes()).unwrap();
}

/// Claude assistant 消息行（带 message.id：事件身份去重的依据）
fn claude_message(id: &str, tokens: u64, rfc3339: &str) -> String {
    format!(
        r#"{{"type":"assistant","message":{{"id":"{id}","model":"claude-opus-4-6","usage":{{"input_tokens":{tokens},"output_tokens":0,"cache_read_input_tokens":0,"cache_creation_input_tokens":0}},"stop_reason":"end_turn"}},"timestamp":"{rfc3339}"}}"#
    )
}

/// 样本 home 的第一轮：只有 Claude 的一份会话日志——前天 1 条（100）、今日 1 条（300；
/// `with_today` = false 时不写，用来取「实测零」样本）、昨天 1 条（200，最后一行）。
/// 这一轮先把消息入账
fn fixture_round_one(tag: &str, with_today: bool) -> (PathBuf, PathBuf) {
    let home = temp_dir(&format!("fixture-{tag}-home"));
    let config = temp_dir(&format!("fixture-{tag}-conf"));
    isolate_env(&home, &config);
    let mut claude = vec![claude_message("msg_older", 100, "2026-07-25T06:00:00Z")];
    if with_today {
        claude.push(claude_message("msg_today", 300, "2026-07-27T02:00:00Z"));
    }
    claude.push(claude_message("msg_yesterday", 200, "2026-07-26T14:00:00Z"));
    let projects = home.join(".claude").join("projects").join("p");
    std::fs::create_dir_all(&projects).unwrap();
    std::fs::write(projects.join("main.jsonl"), lines_of(&claude)).unwrap();
    (home, config)
}

/// 两轮之间发生的事（被第二轮扫到，样本取自第二轮）：
/// - Kimi CLI 开始使用：wire.jsonl 里有今日 2 条用量事件（100 + 50；`with_today` = false 时
///   不写）、昨天 1 条（700）、1 条普通非用量事件、1 行坏 JSON、1 行缺时间戳的用量记录
///   （未识别日志）、结尾 1 行没有换行的用量记录（写入中的残行，本轮不读）
/// - Claude 的新会话文件把一条已入账的旧消息（原会话的最后一行）原样复制了一遍
///   （resume 场景）：不是整个文件的副本，按 message.id 去重——不重复入账、计一条重复记录
///
/// Kimi 的用量记录没有可靠事件身份，逐字节相同的两条可能确实是各自发生的两次调用，
/// 所以不按内容去重——样本里的重复只由 Claude 的 message.id 体现
fn fixture_round_two(home: &Path, with_today: bool) {
    let kimi_home = home.join(".kimi-code");
    std::fs::create_dir_all(kimi_home.join("sessions")).unwrap();
    std::fs::write(kimi_home.join("config.toml"), "").unwrap();
    let mut lines = Vec::new();
    if with_today {
        lines.push(ev(at("2026-07-27T09:00:00+08:00"), 100));
        lines.push(ev(at("2026-07-27T10:30:00+08:00"), 50));
    }
    lines.push(ev(at("2026-07-26T22:00:00+08:00"), 700));
    lines.push(format!(
        r#"{{"type":"context.append_loop_event","event":{{"type":"context.append"}},"time":{}}}"#,
        at("2026-07-27T09:05:00+08:00")
    ));
    lines.push(r#"{"type":"usage.record","model":"kimi-code/k3""#.to_string());
    lines.push(
        r#"{"type":"usage.record","model":"kimi-code/k3","usage":{"inputOther":10,"output":0,"inputCacheRead":0,"inputCacheCreation":0},"usageScope":"turn"}"#.to_string(),
    );
    let wire = wire_path(&kimi_home.join("sessions"), "main");
    write_lines(&wire, &lines);
    append_raw(&wire, &ev(at("2026-07-27T11:45:00+08:00"), 30));

    let copied = claude_message("msg_yesterday", 200, "2026-07-26T14:00:00Z");
    let resume = home
        .join(".claude")
        .join("projects")
        .join("p")
        .join("resume.jsonl");
    std::fs::write(resume, lines_of(&[copied])).unwrap();
}

/// 去掉 WSL 来源行：注册了哪些发行版因机器而异（本机 / CI 不同），
/// 样本只保留与机器无关的来源
fn without_wsl(mut health: ScanHealth) -> ScanHealth {
    health.sources.retain(|source| source.kind != kinds::WSL);
    health
}

/// 样本与真实序列化保持一致：默认逐值比对（契约变了就失败）；设
/// `KIMICODEBAR_UPDATE_FIXTURES=1` 时改写样本文件。按解析后的 JSON 值比对而不是逐字节——
/// 仓库开着 autocrlf，工作区可能是 CRLF
pub(super) fn keep_frontend_fixture(path: &Path, value: &impl serde::Serialize) {
    let rendered = serde_json::to_string_pretty(value).unwrap() + "\n";
    let regenerate =
        "重新生成：设 KIMICODEBAR_UPDATE_FIXTURES=1 后跑 `cargo test front_end_fixture`";
    let update = std::env::var_os("KIMICODEBAR_UPDATE_FIXTURES").is_some();
    match (std::fs::read_to_string(path), update) {
        (Ok(current), false) => {
            let on_disk: serde_json::Value = serde_json::from_str(&current)
                .unwrap_or_else(|e| panic!("样本 {} 不是合法 JSON: {e}", path.display()));
            let fresh: serde_json::Value = serde_json::from_str(&rendered).unwrap();
            assert_eq!(
                on_disk,
                fresh,
                "前端样本 {} 与真实序列化不一致（契约变了却没更新样本）；{regenerate}",
                path.display()
            );
        }
        (_, true) => {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, rendered).unwrap();
            println!("已重新生成前端样本 {}", path.display());
        }
        (Err(e), false) => panic!("前端样本 {} 缺失（{e}）；{regenerate}", path.display()),
    }
}

#[test]
fn front_end_fixture_local_scan_is_real_serialization() {
    let _guard = ENV_LOCK.lock().unwrap();

    // 两轮扫描，样本取第二轮：第一轮只有 Claude（消息入账），两轮之间 Kimi 开始使用、
    // Claude 的新会话复制了一条旧消息。`unreachable_extra` = 再配一个读不到的额外目录
    let scan_two_rounds = |tag: &str, with_today: bool, unreachable_extra: bool| -> ScanView {
        let (home, config) = fixture_round_one(tag, with_today);
        write_settings(&config, vec![]);
        let first = scan_fresh(now_ms(), &tz8());
        assert_eq!(first.health.state, ScanStatus::Ok);
        fixture_round_two(&home, with_today);
        if unreachable_extra {
            let missing = home.join("missing-share");
            write_settings(&config, vec![missing.to_string_lossy().into_owned()]);
        }
        let second = scan_fresh(now_ms(), &tz8());
        restore_env();
        let _ = std::fs::remove_dir_all(&home);
        let _ = std::fs::remove_dir_all(&config);
        second
    };
    // 覆盖完整、今日有事件
    let active = scan_two_rounds("ok", true, false);
    // 覆盖完整、今日没有事件（实测零）
    let quiet = scan_two_rounds("quiet", false, false);
    // 有一个额外目录读不到：本轮覆盖不完整
    let partial = scan_two_rounds("partial", true, true);

    // 样本本身的可信度前提（不成立则样本没有代表意义）
    let source_of = |view: &ScanView, kind: &str| {
        view.health
            .sources
            .iter()
            .find(|source| source.kind == kind)
            .cloned()
            .unwrap_or_else(|| panic!("缺少来源 {kind}"))
    };
    for (view, with_today) in [(&active, true), (&quiet, false)] {
        // Kimi 用量行：今日 2 条（有今日事件时）+ 昨天 1 条；第一轮 Claude 入账的消息数
        let kimi_usage = if with_today { 3 } else { 1 };
        let first_round_usage = if with_today { 3 } else { 2 };
        assert_eq!(view.health.state, ScanStatus::Ok);
        assert!(view.health.unassigned.measured);
        let kimi = source_of(view, kinds::KIMI_CLI);
        assert_eq!(kimi.state, SourceState::Ok);
        assert_eq!(kimi.files, 1);
        assert_eq!(kimi.partial_tails, 1, "结尾没有换行的残行单独计");
        assert_eq!(kimi.lines.usage, kimi_usage);
        assert_eq!(kimi.lines.non_usage, 1);
        assert_eq!(kimi.lines.unrecognized, 2, "坏 JSON + 缺时间戳");
        assert_eq!(kimi.lines.duplicates, 0);
        assert_eq!(
            kimi.unrecognized,
            vec![
                KindCount {
                    kind: "invalid_json".to_string(),
                    count: 1
                },
                KindCount {
                    kind: "missing_time".to_string(),
                    count: 1
                },
            ]
        );
        assert_eq!(kimi.unassigned_events, kimi_usage);
        let claude = source_of(view, kinds::CLAUDE_CODE);
        assert_eq!(claude.state, SourceState::Ok);
        assert_eq!(claude.files, 2, "原会话 + 复制了一条旧消息的新会话");
        assert_eq!(
            claude.lines.usage, 1,
            "新会话里那条旧消息是本轮读到的用量行"
        );
        assert_eq!(
            claude.lines.duplicates, 1,
            "已入账的 message.id 再次出现：按事件身份去重，不重复入账"
        );
        assert_eq!(claude.unassigned_events, 0, "重复记录不是新事件");
        // 本轮行分类 = 两个来源之和
        assert_eq!(
            view.health.lines,
            LineCounts {
                usage: kimi_usage + 1,
                non_usage: 1,
                unrecognized: 2,
                duplicates: 1,
            }
        );
        // 账本建立以来：第一轮的 Claude 用量行也在内
        assert_eq!(
            view.health.lines_total.usage,
            kimi_usage + 1 + first_round_usage
        );
        assert_eq!(view.health.lines_total.non_usage, 1);
        assert_eq!(view.health.lines_total.unrecognized, 2);
        assert_eq!(view.health.lines_total.duplicates, 1);
        assert_eq!(view.health.files_total, 3);
        // 账本建立以来入账的事件：两轮合计（重复记录不算事件）
        assert_eq!(
            view.health.unassigned.events,
            kimi_usage + first_round_usage
        );
    }
    // 今日：Kimi 100 + 50，Claude 300（第二轮复制的那条不重复入账）
    const TODAY: u64 = 100 + 50 + 300;
    assert_eq!(unassigned(&active), TODAY);
    assert_eq!(unassigned(&quiet), 0, "今日没有事件：0 是实测值");
    assert_eq!(
        active.for_account(UNASSIGNED_BUCKET).yesterday_tokens,
        700 + 200
    );
    assert_eq!(quiet.for_account(UNASSIGNED_BUCKET).yesterday_tokens, 900);
    assert_eq!(active.for_account(UNASSIGNED_BUCKET).measured, Some(true));
    assert_eq!(quiet.for_account(UNASSIGNED_BUCKET).measured, Some(true));
    // 最近事件时间以毫秒下发
    assert_eq!(
        source_of(&active, kinds::KIMI_CLI).last_event_at,
        Some(at("2026-07-27T10:30:00+08:00"))
    );
    // 第二轮 Claude 只读到一条已入账的旧消息：没有新事件，不报时间
    assert_eq!(source_of(&active, kinds::CLAUDE_CODE).last_event_at, None);

    assert_eq!(partial.health.state, ScanStatus::Partial);
    assert_eq!(
        source_of(&partial, kinds::EXTRA_DIR).state,
        SourceState::Unreachable
    );
    assert_eq!(source_of(&partial, kinds::KIMI_CLI).state, SourceState::Ok);
    assert_eq!(unassigned(&partial), TODAY);
    assert_eq!(
        partial.for_account(UNASSIGNED_BUCKET).measured,
        Some(false),
        "覆盖不完整：今日的数字只是下界"
    );

    keep_frontend_fixture(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("../src/__fixtures__/local-scan.json"),
        &ScanSamples {
            now: now_ms() / 1000,
            coverage_ok: CoverageOk {
                health: without_wsl(active.health.clone()),
                active_today: active.for_account(UNASSIGNED_BUCKET),
                quiet_today: quiet.for_account(UNASSIGNED_BUCKET),
            },
            partial: PartialCoverage {
                health: without_wsl(partial.health.clone()),
                lower_bound: partial.for_account(UNASSIGNED_BUCKET),
            },
        },
    );
}
