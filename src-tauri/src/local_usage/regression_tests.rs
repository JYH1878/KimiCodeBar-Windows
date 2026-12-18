//! v1.13.0 第二阶段回归样本：先固定行为，再重构扫描状态与文件续读。
//!
//! 每个断言的期望值都由样本逐事件求和直接得出，不从被测实现反推。带「缺口」标注的
//! 用例在 v1.12.0 基线上失败（重复计数 / 少计），修复后必须转绿；标注「对照」的
//! 用例在基线上已成立，重构期间不得回退。

use super::*;
use crate::TEST_ENV_LOCK as ENV_LOCK;

/// UTC+8 固定偏移（与既有测试一致）
fn tz8() -> chrono::FixedOffset {
    chrono::FixedOffset::east_opt(8 * 3600).unwrap()
}

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("kimicodebar-reg-{tag}-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// 基准时刻：2026-07-27 10:00:00 +08:00（epoch 毫秒）
fn base_ms() -> i64 {
    DateTime::parse_from_rfc3339("2026-07-27T10:00:00+08:00")
        .unwrap()
        .timestamp_millis()
}

/// Kimi wire usage.record：tokens 恰为 `tokens`（缓存分量全 0，便于逐事件求和）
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

/// 两层嵌套 sessions 目录下的 wire.jsonl（wd_x/session_y/agents/<agent>/wire.jsonl）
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

/// Kimi-only 扫描入口（与既有测试的 scan_with 同义：harness 输入为空的 scan_full）
fn scan_kimi_only<Tz: TimeZone>(
    scan_targets: &[(PathBuf, Attribution)],
    state_path: &Path,
    now_ms: i64,
    tz: &Tz,
) -> ScanView
where
    Tz::Offset: std::fmt::Display,
{
    scan_full(
        scan_targets,
        &HarnessInput::default(),
        state_path,
        now_ms,
        tz,
    )
}

/// 任意 harness 输入的扫描入口
fn scan_harness<Tz: TimeZone>(
    harness: &HarnessInput,
    state_path: &Path,
    now_ms: i64,
    tz: &Tz,
) -> ScanView
where
    Tz::Offset: std::fmt::Display,
{
    scan_full(&[], harness, state_path, now_ms, tz)
}

fn codex_turn(model: &str, ts_ms: i64) -> String {
    let ts = chrono::DateTime::from_timestamp_millis(ts_ms)
        .unwrap()
        .to_rfc3339();
    format!(r#"{{"timestamp":"{ts}","type":"turn_context","payload":{{"model":"{model}"}}}}"#)
}

/// Codex token_count（last_token_usage 精确值形态，tokens 恰为 `tokens`）
fn codex_tc(tokens: u64, ts_ms: i64) -> String {
    let ts = chrono::DateTime::from_timestamp_millis(ts_ms)
        .unwrap()
        .to_rfc3339();
    format!(
        r#"{{"timestamp":"{ts}","type":"event_msg","payload":{{"type":"token_count","info":{{"last_token_usage":{{"input_tokens":{tokens},"output_tokens":0,"cached_input_tokens":0,"reasoning_output_tokens":0}}}}}}}}"#
    )
}

// ---------------------------------------------------------------------------
// 改名轮转
// ---------------------------------------------------------------------------

/// 缺口 G5：Codex 把会话文件从 sessions/ 移进 archived_sessions/（本机实存 10 条）。
/// 旧实现按路径记偏移：旧路径条目被清理、新路径从 0 重读 → 同一批事件记两遍。
#[test]
fn rotation_codex_sessions_to_archived_no_recount() {
    let dir = temp_dir("codex-rotate");
    let codex = dir.join(".codex");
    let live = codex
        .join("sessions")
        .join("2026")
        .join("07")
        .join("27")
        .join("rollout-a.jsonl");
    write_lines(
        &live,
        &[
            codex_turn("gpt-x", base_ms()),
            codex_tc(100, base_ms() + 60_000),
            codex_tc(150, base_ms() + 120_000),
        ],
    );
    std::fs::write(codex.join("auth.json"), "{}").unwrap();
    let harness = HarnessInput {
        codex_dir: Some(codex.clone()),
        ..HarnessInput::default()
    };
    let state = dir.join("config").join("scan-state.json");
    let (tz, now) = (tz8(), base_ms() + 3_600_000);
    let scan = || scan_harness(&harness, &state, now, &tz);

    assert_eq!(unassigned(&scan()), 250);

    // 归档：移动（内容不变、文件身份不变）
    let archived = codex.join("archived_sessions").join("rollout-a.jsonl");
    std::fs::create_dir_all(archived.parent().unwrap()).unwrap();
    std::fs::rename(&live, &archived).unwrap();
    assert_eq!(unassigned(&scan()), 250, "归档改名不得重复计数");

    // 归档文件继续追加：只增量新事件
    append_lines(&archived, &[codex_tc(25, base_ms() + 180_000)]);
    assert_eq!(unassigned(&scan()), 275);

    let _ = std::fs::remove_dir_all(&dir);
}

/// 缺口 G5（Kimi 通道）：会话目录整体改名，wire.jsonl 跟着搬家。
#[test]
fn rotation_renamed_session_dir_keeps_offsets() {
    let dir = temp_dir("kimi-rotate");
    let sessions = dir.join("sessions");
    let state = dir.join("config").join("scan-state.json");
    let (tz, now) = (tz8(), base_ms() + 3_600_000);
    let scan = || {
        scan_kimi_only(
            &[(sessions.clone(), Attribution::default())],
            &state,
            now,
            &tz,
        )
    };

    let file = wire_path(&sessions, "main");
    write_lines(&file, &[ev(base_ms(), 100), ev(base_ms() + 60_000, 200)]);
    assert_eq!(unassigned(&scan()), 300);

    // 会话目录整体改名（移动，内容不变、文件身份不变）
    std::fs::rename(
        sessions.join("wd_x").join("session_y"),
        sessions.join("wd_x").join("session_y_renamed"),
    )
    .unwrap();
    let moved = sessions
        .join("wd_x")
        .join("session_y_renamed")
        .join("agents")
        .join("main")
        .join("wire.jsonl");
    assert_eq!(unassigned(&scan()), 300, "会话目录改名不得重复计数");

    append_lines(&moved, &[ev(base_ms() + 120_000, 40)]);
    assert_eq!(unassigned(&scan()), 340);

    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------
// 同名替换 / 原地重写 / 截断
// ---------------------------------------------------------------------------

/// 缺口 G6：同一路径换了新文件，新文件比旧偏移长 → 旧实现从旧偏移续读，漏掉开头。
/// 账本语义与截断一致：旧文件已计入的贡献保留，新文件从头全额计入。
#[test]
fn same_path_replacement_counts_new_file_from_start() {
    let dir = temp_dir("replace");
    let sessions = dir.join("sessions");
    let state = dir.join("config").join("scan-state.json");
    let (tz, now) = (tz8(), base_ms() + 3_600_000);
    let scan = || {
        scan_kimi_only(
            &[(sessions.clone(), Attribution::default())],
            &state,
            now,
            &tz,
        )
    };

    let file = wire_path(&sessions, "main");
    write_lines(&file, &[ev(base_ms(), 100)]);
    assert_eq!(unassigned(&scan()), 100);

    // 删除后重建（新文件身份），三条都晚于首扫、总长超过旧偏移
    std::fs::remove_file(&file).unwrap();
    write_lines(
        &file,
        &[
            ev(base_ms() + 60_000, 200),
            ev(base_ms() + 120_000, 300),
            ev(base_ms() + 180_000, 400),
        ],
    );
    assert_eq!(
        unassigned(&scan()),
        100 + 200 + 300 + 400,
        "同名新文件必须从头读"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// 缺口 G6（原地截断重写，文件身份不变）：内容换掉且长度超过旧偏移。
#[test]
fn in_place_rewrite_detected_by_content_anchor() {
    let dir = temp_dir("rewrite");
    let sessions = dir.join("sessions");
    let state = dir.join("config").join("scan-state.json");
    let (tz, now) = (tz8(), base_ms() + 3_600_000);
    let scan = || {
        scan_kimi_only(
            &[(sessions.clone(), Attribution::default())],
            &state,
            now,
            &tz,
        )
    };

    let file = wire_path(&sessions, "main");
    write_lines(&file, &[ev(base_ms(), 100)]);
    assert_eq!(unassigned(&scan()), 100);

    write_lines(
        &file,
        &[
            ev(base_ms() + 60_000, 200),
            ev(base_ms() + 120_000, 300),
            ev(base_ms() + 240_000, 400),
        ],
    );
    assert_eq!(
        unassigned(&scan()),
        100 + 200 + 300 + 400,
        "原地重写不得按旧偏移续读"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// 对照：整文件重写但已计入前缀逐字节相同、只在其后追加——不得把前缀再记一遍。
#[test]
fn rewrite_with_identical_prefix_continues_without_recount() {
    let dir = temp_dir("rewrite-same");
    let sessions = dir.join("sessions");
    let state = dir.join("config").join("scan-state.json");
    let (tz, now) = (tz8(), base_ms() + 3_600_000);
    let scan = || {
        scan_kimi_only(
            &[(sessions.clone(), Attribution::default())],
            &state,
            now,
            &tz,
        )
    };

    let file = wire_path(&sessions, "main");
    write_lines(&file, &[ev(base_ms(), 100), ev(base_ms() + 60_000, 200)]);
    assert_eq!(unassigned(&scan()), 300);

    let mut content = std::fs::read_to_string(&file).unwrap();
    content.push_str(&ev(base_ms() + 120_000, 50));
    content.push('\n');
    std::fs::write(&file, content).unwrap();
    assert_eq!(unassigned(&scan()), 350, "前缀未变只应增量新行");

    let _ = std::fs::remove_dir_all(&dir);
}

/// 对照（既有取舍）：截断变短后从头读，旧贡献保留（最多重复一次）。
#[test]
fn truncated_file_rereads_from_start_keeping_prior_contributions() {
    let dir = temp_dir("truncate");
    let sessions = dir.join("sessions");
    let state = dir.join("config").join("scan-state.json");
    let (tz, now) = (tz8(), base_ms() + 3_600_000);
    let scan = || {
        scan_kimi_only(
            &[(sessions.clone(), Attribution::default())],
            &state,
            now,
            &tz,
        )
    };

    let file = wire_path(&sessions, "main");
    write_lines(&file, &[ev(base_ms(), 100), ev(base_ms() + 60_000, 200)]);
    assert_eq!(unassigned(&scan()), 300);

    std::fs::write(&file, format!("{}\n", ev(base_ms() + 120_000, 40))).unwrap();
    assert_eq!(unassigned(&scan()), 300 + 40);

    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------
// 重复路径
// ---------------------------------------------------------------------------

/// 缺口：同一文件经两个路径进入扫描（硬链接 / 大小写变体）→ 只记一次。
#[test]
fn same_file_via_two_paths_counted_once() {
    let dir = temp_dir("hardlink");
    let sessions_a = dir.join("home-a").join("sessions");
    let file_a = wire_path(&sessions_a, "main");
    write_lines(&file_a, &[ev(base_ms(), 100), ev(base_ms() + 60_000, 50)]);

    let sessions_b = dir.join("home-b").join("sessions");
    std::fs::create_dir_all(wire_path(&sessions_b, "main").parent().unwrap()).unwrap();
    std::fs::hard_link(&file_a, wire_path(&sessions_b, "main")).unwrap();

    let state = dir.join("config").join("scan-state.json");
    let (tz, now) = (tz8(), base_ms() + 3_600_000);
    let targets = vec![
        (sessions_a, Attribution::default()),
        (sessions_b, Attribution::default()),
    ];
    let view = scan_kimi_only(&targets, &state, now, &tz);
    assert_eq!(unassigned(&view), 150, "同一文件的两个路径只记一次");
    let again = scan_kimi_only(&targets, &state, now, &tz);
    assert_eq!(unassigned(&again), 150);

    let _ = std::fs::remove_dir_all(&dir);
}

/// 对照：同一 (目录, 快照) 目标重复出现两次，不重复计数。
#[test]
fn duplicated_scan_target_counted_once() {
    let dir = temp_dir("dup-target");
    let sessions = dir.join("sessions");
    write_lines(
        &wire_path(&sessions, "main"),
        &[ev(base_ms(), 100), ev(base_ms() + 60_000, 50)],
    );
    let state = dir.join("config").join("scan-state.json");
    let (tz, now) = (tz8(), base_ms() + 3_600_000);
    let targets = vec![
        (sessions.clone(), Attribution::default()),
        (sessions, Attribution::default()),
    ];
    assert_eq!(unassigned(&scan_kimi_only(&targets, &state, now, &tz)), 150);
    assert_eq!(unassigned(&scan_kimi_only(&targets, &state, now, &tz)), 150);

    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------
// 残行续读 / 内容相同的记录
// ---------------------------------------------------------------------------

/// 对照：写入中的残行不消费，写全后下一轮只计一次。
#[test]
fn partial_tail_counted_once_after_completion() {
    let dir = temp_dir("partial");
    let sessions = dir.join("sessions");
    let state = dir.join("config").join("scan-state.json");
    let (tz, now) = (tz8(), base_ms() + 3_600_000);
    let scan = || {
        scan_kimi_only(
            &[(sessions.clone(), Attribution::default())],
            &state,
            now,
            &tz,
        )
    };

    let file = wire_path(&sessions, "main");
    let full = ev(base_ms() + 60_000, 200);
    let half = full[..full.len() / 2].to_string();
    write_lines(&file, &[ev(base_ms(), 100)]);
    let mut content = std::fs::read_to_string(&file).unwrap();
    content.push_str(&half);
    std::fs::write(&file, &content).unwrap();
    assert_eq!(unassigned(&scan()), 100, "残行不得计入");

    append_lines(&file, &[full[half.len()..].to_string()]);
    assert_eq!(unassigned(&scan()), 300, "写全后恰好计一次");
    assert_eq!(unassigned(&scan()), 300);

    let _ = std::fs::remove_dir_all(&dir);
}

/// 对照：去重只认来源/文件/事件身份，不按行内容哈希——
/// 同一行内容出现两次是两条各自发生的记录；两个内容逐字节相同的文件各算一次。
#[test]
fn identical_lines_and_files_each_count() {
    let dir = temp_dir("identical");
    let sessions = dir.join("sessions");
    let state = dir.join("config").join("scan-state.json");
    let (tz, now) = (tz8(), base_ms() + 3_600_000);
    let scan = || {
        scan_kimi_only(
            &[(sessions.clone(), Attribution::default())],
            &state,
            now,
            &tz,
        )
    };

    write_lines(
        &wire_path(&sessions, "main"),
        &[ev(base_ms(), 100), ev(base_ms(), 100)],
    );
    write_lines(
        &wire_path(&sessions, "agent-0"),
        &[ev(base_ms(), 100), ev(base_ms(), 100)],
    );
    assert_eq!(unassigned(&scan()), 400);
    assert_eq!(unassigned(&scan()), 400);

    let _ = std::fs::remove_dir_all(&dir);
}

/// 对照：两个 home 各自持有内容相同的文件，归属各随自己 home 的快照，互不串、不互相抵消。
#[test]
fn identical_files_in_two_homes_keep_own_attribution() {
    let dir = temp_dir("identical-homes");
    let state = dir.join("config").join("scan-state.json");
    let (tz, now) = (tz8(), base_ms() + 3_600_000);
    let accounts = || {
        vec![
            (
                "acc-a".to_string(),
                AccountCreds {
                    api_key: Some("sk-kimi-a".to_string()),
                    ..Default::default()
                },
            ),
            (
                "acc-b".to_string(),
                AccountCreds {
                    api_key: Some("sk-kimi-b".to_string()),
                    ..Default::default()
                },
            ),
        ]
    };
    let attr = |key: &str| Attribution {
        cli: CliCredentials {
            kimi_api_key: Some(key.to_string()),
            ..Default::default()
        },
        kimi_accounts: accounts(),
        ..Default::default()
    };
    let sessions_a = dir.join("home-a").join("sessions");
    let sessions_b = dir.join("home-b").join("sessions");
    write_lines(
        &wire_path(&sessions_a, "main"),
        &[ev(base_ms(), 100), ev(base_ms(), 100)],
    );
    write_lines(
        &wire_path(&sessions_b, "main"),
        &[ev(base_ms(), 100), ev(base_ms(), 100)],
    );

    let targets = vec![
        (sessions_a, attr("sk-kimi-a")),
        (sessions_b, attr("sk-kimi-b")),
    ];
    let view = scan_kimi_only(&targets, &state, now, &tz);
    assert_eq!(view.for_account("acc-a").today_tokens, 200);
    assert_eq!(view.for_account("acc-b").today_tokens, 200);
    assert!(!view.by_account.contains_key(UNASSIGNED_BUCKET));
    let again = scan_kimi_only(&targets, &state, now, &tz);
    assert_eq!(again.for_account("acc-a").today_tokens, 200);
    assert_eq!(again.for_account("acc-b").today_tokens, 200);

    let _ = std::fs::remove_dir_all(&dir);
}

/// 验收缺陷：内容相同的两份独立账号日志**分两轮**出现时，第二轮出现的 B 不得认领
/// 第一轮 A 的游标（不同 home = 不同来源，前缀相同也不能共用已计入游标）；
/// 每轮均从磁盘重读账本，最终 A=200、B=200、合计 400、未归属 0
#[test]
fn identical_files_appearing_in_separate_rounds_keep_own_attribution() {
    let dir = temp_dir("identical-homes-two-rounds");
    let state = dir.join("config").join("scan-state.json");
    let (tz, now) = (tz8(), base_ms() + 3_600_000);
    let accounts = || {
        vec![
            (
                "acc-a".to_string(),
                AccountCreds {
                    api_key: Some("sk-kimi-a".to_string()),
                    ..Default::default()
                },
            ),
            (
                "acc-b".to_string(),
                AccountCreds {
                    api_key: Some("sk-kimi-b".to_string()),
                    ..Default::default()
                },
            ),
        ]
    };
    let attr = |key: &str| Attribution {
        cli: CliCredentials {
            kimi_api_key: Some(key.to_string()),
            ..Default::default()
        },
        kimi_accounts: accounts(),
        ..Default::default()
    };
    let sessions_a = dir.join("home-a").join("sessions");
    let sessions_b = dir.join("home-b").join("sessions");
    write_lines(
        &wire_path(&sessions_a, "main"),
        &[ev(base_ms(), 100), ev(base_ms(), 100)],
    );

    // 第一轮：只有 A → A=200、B=0、未归属 0
    let round1 = scan_kimi_only(&[(sessions_a.clone(), attr("sk-kimi-a"))], &state, now, &tz);
    assert_eq!(round1.for_account("acc-a").today_tokens, 200);
    assert_eq!(round1.for_account("acc-b").today_tokens, 0);
    assert!(!round1.by_account.contains_key(UNASSIGNED_BUCKET));

    // 第二轮：新增 B 的独立文件（内容与 A 逐字节相同）→ A=200、B=200
    write_lines(
        &wire_path(&sessions_b, "main"),
        &[ev(base_ms(), 100), ev(base_ms(), 100)],
    );
    let targets = vec![
        (sessions_a.clone(), attr("sk-kimi-a")),
        (sessions_b.clone(), attr("sk-kimi-b")),
    ];
    let round2 = scan_kimi_only(&targets, &state, now, &tz);
    assert_eq!(round2.for_account("acc-a").today_tokens, 200);
    assert_eq!(
        round2.for_account("acc-b").today_tokens,
        200,
        "独立来源 B 不得复用 A 的游标而漏计"
    );

    // 重新读取磁盘账本复扫：合计仍为 400、未归属 0、游标带来源根
    let round3 = scan_kimi_only(&targets, &state, now, &tz);
    assert_eq!(round3.for_account("acc-a").today_tokens, 200);
    assert_eq!(round3.for_account("acc-b").today_tokens, 200);
    assert!(!round3.by_account.contains_key(UNASSIGNED_BUCKET));
    let persisted = load_state(&state);
    assert_eq!(persisted.version, STATE_VERSION);
    assert_eq!(
        persisted.origins.len(),
        persisted.files.len(),
        "每个游标都记录了跨重启稳定的来源根"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// 同一 home 下不同会话是独立事件来源：即使日志逐字节相同，后出现的会话也不得
/// 认领先前会话的游标；重读磁盘账本复扫仍应各计一次。
#[test]
fn identical_files_in_distinct_sessions_same_home_each_count() {
    let dir = temp_dir("identical-sessions-two-rounds");
    let sessions = dir.join("home").join("sessions");
    let state = dir.join("config").join("scan-state.json");
    let (tz, now) = (tz8(), base_ms() + 3_600_000);
    let scan = || {
        scan_kimi_only(
            &[(sessions.clone(), Attribution::default())],
            &state,
            now,
            &tz,
        )
    };
    let record = ev(base_ms(), 100);
    write_lines(&wire_path(&sessions, "main"), std::slice::from_ref(&record));
    assert_eq!(unassigned(&scan()), 100);

    let other = sessions
        .join("wd_x")
        .join("session_other")
        .join("agents")
        .join("main")
        .join("wire.jsonl");
    write_lines(&other, &[record]);
    assert_eq!(
        unassigned(&scan()),
        200,
        "后出现的独立会话必须从头计入自己的 100 Token"
    );
    assert_eq!(unassigned(&scan()), 200, "磁盘账本复扫不得重复或漏计");

    let _ = std::fs::remove_dir_all(&dir);
}

/// 内容认领必须先按来源/会话筛候选，再应用前缀比对次数上限；其他来源的相同文件
/// 不得占满名额，使最后一个来源中的真实副本被当成全新文件而重复计入。
#[test]
fn real_copy_adopts_cursor_after_unrelated_candidates_are_filtered() {
    let dir = temp_dir("eligible-candidates-before-limit");
    let state = dir.join("config").join("scan-state.json");
    let (tz, now) = (tz8(), base_ms() + 3_600_000);
    let mut roots: Vec<PathBuf> = ["root-a", "root-b", "root-c", "root-d", "root-e"]
        .iter()
        .map(|name| dir.join(name).join("sessions"))
        .collect();
    roots.sort();
    let record = ev(base_ms(), 100);
    for sessions in &roots {
        write_lines(&wire_path(sessions, "main"), std::slice::from_ref(&record));
    }
    let targets: Vec<(PathBuf, Attribution)> = roots
        .iter()
        .cloned()
        .map(|sessions| (sessions, Attribution::default()))
        .collect();
    let scan = || scan_kimi_only(&targets, &state, now, &tz);
    assert_eq!(unassigned(&scan()), 500);

    let original = wire_path(roots.last().unwrap(), "main");
    let copy = wire_path(roots.last().unwrap(), "copy");
    std::fs::create_dir_all(copy.parent().unwrap()).unwrap();
    std::fs::copy(&original, &copy).unwrap();
    append_lines(&copy, &[ev(base_ms() + 60_000, 40)]);
    assert_eq!(
        unassigned(&scan()),
        540,
        "真实副本只应追加 40 Token，不得重计已复制的 100 Token"
    );
    assert_eq!(unassigned(&scan()), 540, "重启复扫仍应只计新增记录");

    let _ = std::fs::remove_dir_all(&dir);
}

/// v8 派生账本可能同时含有「同 home 跨会话漏计」与「真实副本重复计」。
/// 版本递增后必须丢弃这些聚合，按现存文件重建；重读账本复扫仍保持准确。
#[test]
fn v8_ledger_with_session_miss_and_copy_recount_discarded_and_rescanned() {
    let dir = temp_dir("v8-session-copy-rescan");
    let state = dir.join("config").join("scan-state.json");
    let (tz, now) = (tz8(), base_ms() + 3_600_000);
    let attr = |id: &str, key: &str| Attribution {
        cli: CliCredentials {
            kimi_api_key: Some(key.to_string()),
            ..Default::default()
        },
        kimi_accounts: vec![(
            id.to_string(),
            AccountCreds {
                api_key: Some(key.to_string()),
                ..Default::default()
            },
        )],
        ..Default::default()
    };
    let sessions_a = dir.join("home-a").join("sessions");
    let sessions_b = dir.join("home-b").join("sessions");
    let record = ev(base_ms(), 100);
    write_lines(
        &wire_path(&sessions_a, "main"),
        std::slice::from_ref(&record),
    );
    write_lines(
        &sessions_a
            .join("wd_x")
            .join("session_other")
            .join("agents")
            .join("main")
            .join("wire.jsonl"),
        std::slice::from_ref(&record),
    );
    write_lines(&wire_path(&sessions_b, "main"), &[record]);
    write_lines(
        &wire_path(&sessions_b, "copy"),
        &[ev(base_ms(), 100), ev(base_ms() + 60_000, 40)],
    );

    let key_a = "acc-a";
    let key_b = "acc-b";
    let v8 = serde_json::json!({
        "version": 8,
        "last_scan_at": now / 1000 - 60,
        "files": {},
        "buckets": {
            key_a: { "by_date": { "2026-07-27": 100 }, "by_date_model": {}, "last_event_at": base_ms(), "events": 1 },
            key_b: { "by_date": { "2026-07-27": 340 }, "by_date_model": {}, "last_event_at": base_ms() + 60_000, "events": 4 }
        }
    });
    std::fs::create_dir_all(state.parent().unwrap()).unwrap();
    std::fs::write(&state, serde_json::to_vec(&v8).unwrap()).unwrap();
    let targets = vec![
        (sessions_a, attr(key_a, "sk-kimi-a")),
        (sessions_b, attr(key_b, "sk-kimi-b")),
    ];
    let scan = || scan_kimi_only(&targets, &state, now, &tz);

    let rebuilt = scan();
    assert_eq!(rebuilt.for_account(key_a).today_tokens, 200);
    assert_eq!(rebuilt.for_account(key_b).today_tokens, 240);
    assert!(!rebuilt.by_account.contains_key(UNASSIGNED_BUCKET));
    assert_eq!(load_state(&state).version, STATE_VERSION);
    let reread = scan();
    assert_eq!(reread.for_account(key_a).today_tokens, 200);
    assert_eq!(reread.for_account(key_b).today_tokens, 240);

    let _ = std::fs::remove_dir_all(&dir);
}

/// STATE_VERSION 7→8：含跨来源漏计与幽灵聚合的 v7 派生账本整体丢弃，按现存日志重扫归位；
/// 同目录的 settings.json 与 history-<id>.json 原样保留
#[test]
fn v7_ledger_with_missed_cross_home_counts_discarded_and_rescanned() {
    let dir = temp_dir("v7-cross-home-rescan");
    let config = dir.join("config");
    let state_path = config.join("scan-state.json");
    let (tz, now) = (tz8(), base_ms() + 3_600_000);
    let accounts = || {
        vec![
            (
                "acc-a".to_string(),
                AccountCreds {
                    api_key: Some("sk-kimi-a".to_string()),
                    ..Default::default()
                },
            ),
            (
                "acc-b".to_string(),
                AccountCreds {
                    api_key: Some("sk-kimi-b".to_string()),
                    ..Default::default()
                },
            ),
        ]
    };
    let attr = |key: &str| Attribution {
        cli: CliCredentials {
            kimi_api_key: Some(key.to_string()),
            ..Default::default()
        },
        kimi_accounts: accounts(),
        ..Default::default()
    };
    let sessions_a = dir.join("home-a").join("sessions");
    let sessions_b = dir.join("home-b").join("sessions");
    let wire_a = wire_path(&sessions_a, "main");
    let wire_b = wire_path(&sessions_b, "main");
    write_lines(&wire_a, &[ev(base_ms(), 100), ev(base_ms(), 100)]);
    write_lines(&wire_b, &[ev(base_ms(), 100), ev(base_ms(), 100)]);

    // 伪造 v7 账本：A 被记入幽灵 999999、B 因跨来源认领漏计为 0，游标已推到文件末尾
    let key_a = tail::path_key(&wire_a);
    let key_b = tail::path_key(&wire_b);
    let len_a = std::fs::metadata(&wire_a).unwrap().len();
    let len_b = std::fs::metadata(&wire_b).unwrap().len();
    let v7 = serde_json::json!({
        "version": 7,
        "last_scan_at": now / 1000 - 60,
        "first_scan_at": now / 1000 - 3600,
        "files": {
            key_a.clone(): { "offset": len_a, "ident": { "head": 1, "head_len": 10 }, "prefix_hash": 1, "anchor": 1 },
            key_b.clone(): { "offset": len_b, "ident": { "head": 1, "head_len": 10 }, "prefix_hash": 1, "anchor": 1 }
        },
        "buckets": {
            "acc-a": { "by_date": { "2026-07-27": 999999 }, "by_date_model": {}, "last_event_at": base_ms(), "events": 9 },
            "acc-b": { "by_date": { "2026-07-27": 0 }, "by_date_model": {}, "last_event_at": null, "events": 0 }
        }
    });
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(&state_path, serde_json::to_vec(&v7).unwrap()).unwrap();
    let settings_bytes = br#"{"accounts":[{"id":"acc-a","name":"A"},{"id":"acc-b","name":"B"}]}"#;
    let history_bytes = br#"{"points":[{"t":1785117600,"weekly":12.5}]}"#;
    std::fs::write(config.join("settings.json"), settings_bytes).unwrap();
    std::fs::write(config.join("history-acc-a.json"), history_bytes).unwrap();

    let targets = vec![
        (sessions_a, attr("sk-kimi-a")),
        (sessions_b, attr("sk-kimi-b")),
    ];
    let view = scan_kimi_only(&targets, &state_path, now, &tz);
    assert_eq!(
        view.for_account("acc-a").today_tokens,
        200,
        "幽灵聚合必须丢弃"
    );
    assert_eq!(
        view.for_account("acc-b").today_tokens,
        200,
        "漏计的 B 必须重扫归位"
    );
    assert!(!view.by_account.contains_key(UNASSIGNED_BUCKET));
    let rebuilt = load_state(&state_path);
    assert_eq!(rebuilt.version, STATE_VERSION);
    assert_eq!(rebuilt.origins.len(), 2);

    assert_eq!(
        std::fs::read(config.join("settings.json")).unwrap(),
        settings_bytes
    );
    assert_eq!(
        std::fs::read(config.join("history-acc-a.json")).unwrap(),
        history_bytes
    );

    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------
// 账号切换（真实 keyring + config.toml，scan_fresh 全链）
// ---------------------------------------------------------------------------

/// 账号切换：同一 home 换 key 后，新事件归新账号，旧账号账面不动；
/// 换成未登记的 key 后新事件进未归属桶；全程无重复计数。
#[test]
fn account_switch_attributes_new_events_only() {
    let _guard = ENV_LOCK.lock().unwrap();
    let home = temp_dir("switch-home");
    let config = temp_dir("switch-conf");
    std::env::set_var("USERPROFILE", &home);
    std::env::set_var("KIMICODEBAR_CONFIG_DIR", &config);
    std::env::set_var(
        "KIMICODEBAR_KEYRING_SERVICE",
        format!("KimiCodeBar-test-{}", uuid::Uuid::new_v4()),
    );
    std::env::set_var("KIMICODEBAR_WSL_ROOT", home.join("no-wsl"));
    std::env::remove_var("KIMI_SECONDARY_MODEL");

    let kimi_home = home.join(".kimi-code");
    std::fs::create_dir_all(kimi_home.join("sessions")).unwrap();
    let settings = crate::storage::Settings {
        accounts: ["acc-a", "acc-b"]
            .iter()
            .enumerate()
            .map(|(idx, id)| crate::storage::Account {
                id: id.to_string(),
                name: format!("账号 {}", idx + 1),
                login_method: Some("api_key".to_string()),
                provider: "kimi".to_string(),
                ..Default::default()
            })
            .collect(),
        ..Default::default()
    };
    std::fs::write(
        config.join("settings.json"),
        serde_json::to_string(&settings).unwrap(),
    )
    .unwrap();
    // 假 key 只进隔离 keyring，不落源码字面量相邻的明文形态
    let (key_a, key_b) = (
        format!("sk-kimi-{}", "reg-a"),
        format!("sk-kimi-{}", "reg-b"),
    );
    crate::creds::save_api_key("acc-a", &key_a).unwrap();
    crate::creds::save_api_key("acc-b", &key_b).unwrap();
    let set_cli_key = |key: &str| {
        std::fs::write(
            kimi_home.join("config.toml"),
            format!("[providers.\"managed:kimi-code\"]\napi_key = \"{key}\"\n"),
        )
        .unwrap();
    };

    let now_ms = base_ms() + 3_600_000;
    let file = wire_path(&kimi_home.join("sessions"), "main");
    set_cli_key(&key_a);
    write_lines(&file, &[ev(base_ms(), 100)]);
    let view = scan_fresh(now_ms, &tz8());
    assert_eq!(view.for_account("acc-a").today_tokens, 100);
    assert_eq!(view.for_account("acc-b").today_tokens, 0);
    assert!(!view.by_account.contains_key(UNASSIGNED_BUCKET));

    // 换号：acc-b 的 key + 新事件
    set_cli_key(&key_b);
    append_lines(&file, &[ev(base_ms() + 60_000, 200)]);
    let view = scan_fresh(now_ms, &tz8());
    assert_eq!(
        view.for_account("acc-a").today_tokens,
        100,
        "旧账号账面不动"
    );
    assert_eq!(
        view.for_account("acc-b").today_tokens,
        200,
        "新事件归新账号"
    );
    assert!(!view.by_account.contains_key(UNASSIGNED_BUCKET));

    // 换成未登记的 key：新事件进未归属桶
    set_cli_key(&format!("sk-kimi-{}", "reg-unknown"));
    append_lines(&file, &[ev(base_ms() + 120_000, 400)]);
    let view = scan_fresh(now_ms, &tz8());
    assert_eq!(view.for_account("acc-a").today_tokens, 100);
    assert_eq!(view.for_account("acc-b").today_tokens, 200);
    assert_eq!(unassigned(&view), 400, "归属无法确认的事件进未归属桶");

    // 再扫一轮：不重复
    let view = scan_fresh(now_ms, &tz8());
    assert_eq!(view.for_account("acc-a").today_tokens, 100);
    assert_eq!(view.for_account("acc-b").today_tokens, 200);
    assert_eq!(unassigned(&view), 400);

    std::env::remove_var("USERPROFILE");
    std::env::remove_var("KIMICODEBAR_CONFIG_DIR");
    std::env::remove_var("KIMICODEBAR_KEYRING_SERVICE");
    std::env::remove_var("KIMICODEBAR_WSL_ROOT");
    let _ = std::fs::remove_dir_all(&home);
    let _ = std::fs::remove_dir_all(&config);
}

#[test]
fn fork_child_first_restart_archive_and_v9_rebuild() {
    let dir = temp_dir("fork-first");
    let child = dir.join("sessions/a.jsonl");
    let h = HarnessInput {
        codex_dir: Some(dir.clone()),
        ..Default::default()
    };
    let path = dir.join("state.json");
    let scan = || unassigned(&scan_harness(&h, &path, base_ms() + 10000, &tz8()));
    let meta = serde_json::json!({"type":"session_meta","payload":{"id":"child","forked_from_id":"parent","timestamp":"2026-07-27T02:00:00Z"}});
    write_lines(&child, &[meta.to_string(), codex_tc(110, base_ms())]);
    assert_eq!(scan(), 0);
    let task = serde_json::json!({"type":"event_msg","payload":{"type":"task_started","started_at":base_ms()/1000}});
    append_lines(&child, &[task.to_string(), codex_tc(25, base_ms() + 1000)]);
    assert_eq!(scan(), 25);
    write_lines(
        &dir.join("sessions/b.jsonl"),
        &[codex_tc(110, base_ms() - 1)],
    );
    assert_eq!(scan(), 135);
    let archive = dir.join("archived_sessions/c.jsonl");
    std::fs::create_dir_all(archive.parent().unwrap()).unwrap();
    std::fs::copy(&child, &archive).unwrap();
    assert_eq!(scan(), 135);
    let mut old = state::load_state(&path);
    old.version = 9;
    old.buckets.clear();
    state::save_state(&path, &old).unwrap();
    assert_eq!(scan(), 135);
    assert_eq!(state::load_state(&path).version, state::STATE_VERSION);
}

#[test]
fn claude_split_components_resume() {
    let dir = temp_dir("stream");
    let log = dir.join("projects/p/main.jsonl");
    let h = HarnessInput {
        claude_dir: Some(dir.clone()),
        ..Default::default()
    };
    let scan = || {
        unassigned(&scan_harness(
            &h,
            &dir.join("state.json"),
            base_ms(),
            &tz8(),
        ))
    };
    let line = |i, o| {
        serde_json::json!({"type":"assistant","requestId":"r","timestamp":"2026-07-27T02:00:00Z","message":{"id":"m","usage":{"input_tokens":i,"output_tokens":o}}}).to_string()
    };
    write_lines(&log, &[line(100, 20)]);
    assert_eq!(scan(), 120);
    append_lines(&log, &[line(0, 30)]);
    assert_eq!(scan(), 130);
    write_lines(&dir.join("projects/p/resume.jsonl"), &[line(100, 30)]);
    assert_eq!(scan(), 130);
}

#[test]
fn sqlite_pending_wal_partial_recovery() {
    let dir = temp_dir("wal");
    let other = dir.join("other");
    std::fs::create_dir_all(&other).unwrap();
    let h = HarnessInput {
        opencode_data_dirs: vec![dir.clone(), other.clone()],
        ..Default::default()
    };
    let scan = || scan_harness(&h, &dir.join("state.json"), base_ms() + 1000, &tz8());
    let db = rusqlite::Connection::open(dir.join("opencode.db")).unwrap();
    let schema="CREATE TABLE message(id TEXT PRIMARY KEY,time_created INTEGER,time_updated INTEGER,data TEXT)";
    db.execute_batch("PRAGMA journal_mode=WAL; CREATE TABLE part(data TEXT); INSERT INTO part VALUES ('step-finish');").unwrap();
    db.execute_batch(schema).unwrap();
    let insert = |db: &rusqlite::Connection, id: &str, ts: i64, done: i64| {
        db.execute("INSERT INTO message VALUES(?1,?2,?2,?3)",rusqlite::params![id,ts,serde_json::json!({"role":"assistant","tokens":{"input":70},"time":{"completed":done}}).to_string()]).unwrap();
    };
    insert(&db, "old", base_ms() - 600000, 0);
    insert(&db, "new", base_ms(), 1);
    let bad = rusqlite::Connection::open(other.join("opencode.db")).unwrap();
    let partial = scan();
    assert_eq!(unassigned(&partial), 70);
    assert!(!partial.health.unassigned.measured);
    assert!(partial
        .health
        .sources
        .iter()
        .any(|s| s.kind == "opencode" && s.state == health::SourceState::ReadError));
    db.execute_batch("UPDATE message SET data='{' WHERE id='old'")
        .unwrap();
    assert_eq!(unassigned(&scan()), 70);
    db.execute_batch(r#"UPDATE message SET data='{"role":"assistant","tokens":{"input":70},"time":{"completed":0}}' WHERE id='old'"#).unwrap();
    db.execute_batch("UPDATE message SET data=json_set(data,'$.time.completed',1) WHERE id='old'")
        .unwrap();
    bad.execute_batch(schema).unwrap();
    insert(&bad, "third", base_ms(), 1);
    let recovered = scan();
    assert_eq!(unassigned(&recovered), 210);
    assert!(recovered.health.unassigned.measured);
    assert_eq!(unassigned(&scan()), 210);
}

#[test]
fn workflow_nested_copies_and_incomplete_source() {
    let dir = temp_dir("nested");
    let root = dir.join("cli/rollout");
    let h = HarnessInput {
        zcode_dir: Some(dir.clone()),
        ..Default::default()
    };
    let scan = || scan_harness(&h, &dir.join("state.json"), base_ms(), &tz8());
    let line = |id: &str| {
        serde_json::json!({"requestId":id,"attempt":1,"completedAt":"2026-07-27T02:00:00Z","response":{"usage":{"inputTokens":80,"outputTokens":20}}}).to_string()
    };
    write_lines(&root.join("model-io-a.jsonl"), &[line("parent")]);
    let deep = root.join("workflows/w/steps/s/subagents/a/subagents/b");
    write_lines(
        &deep.join("model-io-b.jsonl"),
        &[line("parent"), line("child")],
    );
    write_lines(&deep.join("summary.jsonl"), &[line("summary")]);
    engine::take_trace();
    assert_eq!(unassigned(&scan()), 200);
    let mut ids: Vec<_> = engine::take_trace()
        .into_iter()
        .map(|v| v["id"].to_string())
        .collect();
    ids.sort();
    assert_eq!(ids, [r#""child""#, r#""parent""#]);
    assert_eq!(unassigned(&scan()), 200);
    std::fs::create_dir_all(deep.join("a/b/c/d/e/f/g/h/i/j/k")).unwrap();
    let partial = scan();
    assert_eq!(unassigned(&partial), 200);
    assert!(!partial.health.unassigned.measured);
}

#[test]
fn review_same_second_inherited_task() {
    let dir = temp_dir("same-second");
    let h = HarnessInput {
        codex_dir: Some(dir.clone()),
        ..Default::default()
    };
    let scan = || {
        unassigned(&scan_harness(
            &h,
            &dir.join("state.json"),
            base_ms() + 5000,
            &tz8(),
        ))
    };
    let child = dir.join("sessions/child.jsonl");
    let task = |n: i64| {
        serde_json::json!({"type":"event_msg","payload":{"type":"task_started","started_at":base_ms()/1000+n}}).to_string()
    };
    write_lines(&child,&[r#"{"type":"session_meta","payload":{"id":"branch","forked_from_id":"root","timestamp":"2026-07-27T02:00:00.500Z"}}"#.into(),task(0),codex_tc(110,base_ms()+800)]);
    assert_eq!(scan(), 0);
    append_lines(&child, &[task(1), codex_tc(25, base_ms() + 2000)]);
    assert_eq!(scan(), 25);
}

#[test]
fn review_zcode_provider_collision_and_cursor() {
    let dir = temp_dir("two-providers");
    let h = HarnessInput {
        zcode_dir: Some(dir.clone()),
        ..Default::default()
    };
    let path = dir.join("state.json");
    let scan = || unassigned(&scan_harness(&h, &path, base_ms(), &tz8()));
    let line = |provider: &str, attempt: Option<u64>| {
        serde_json::json!({"model":{"providerId":provider},"requestId":"shared","attempt":attempt,"completedAt":"2026-07-27T02:00:00Z","response":{"usage":{"inputTokens":100}}}).to_string()
    };
    let file = dir.join("cli/rollout/model-io-test.jsonl");
    write_lines(&file, &[line("a", Some(1)), line("b", Some(1))]);
    assert_eq!(scan(), 200);
    let before = state::load_state(&path);
    assert_eq!(
        before.files.values().next().unwrap().offset,
        std::fs::metadata(&file).unwrap().len()
    );
    assert_eq!(scan(), 200);
    let after = state::load_state(&path);
    assert_eq!(before.files, after.files);
    assert_eq!(before.line_counts.usage, after.line_counts.usage);
    append_lines(
        &file,
        &[line("a", None), line("a", Some(0)), line("b", Some(1))],
    );
    assert_eq!(scan(), 400);
}

#[test]
fn zcode_ambiguous_and_unknown_provider_stay_unassigned() {
    let dir = temp_dir("provider");
    let h = HarnessInput {
        zcode_dir: Some(dir.clone()),
        key_accounts: vec![
            ("fixture".into(), "a".into()),
            ("fixture".into(), "b".into()),
        ],
        ..Default::default()
    };
    std::fs::create_dir_all(dir.join("v2")).unwrap();
    std::fs::write(
        dir.join("v2/config.json"),
        r#"{"provider":{"p":{"options":{"apiKey":"fixture"}}}}"#,
    )
    .unwrap();
    let line = |id: &str| {
        serde_json::json!({"model":{"providerId":id},"requestId":id,"attempt":1,"completedAt":"2026-07-27T02:00:00Z","response":{"usage":{"inputTokens":100}}}).to_string()
    };
    write_lines(
        &dir.join("cli/rollout/model-io-a.jsonl"),
        &[line("p"), line("unknown")],
    );
    let view = scan_harness(&h, &dir.join("state.json"), base_ms(), &tz8());
    assert_eq!(unassigned(&view), 200);
}
