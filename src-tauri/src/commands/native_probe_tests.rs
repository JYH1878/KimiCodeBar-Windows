//! 真实 WebView2 设置入口验收探针（显式 `--features native-probe` 才编译；常规 cargo test 无窗口）。
//!
//! 一键复跑（自动准备隔离样本、独立凭据服务、独立 identifier EXE 与重启核对）：
//!   node scripts/verify-phase-two-native.mjs
//! 单独运行本探针（先 `npm run build`，并准备好隔离目录与样本）：
//!   cd src-tauri
//!   KIMICODEBAR_CONFIG_DIR=<…/phase2-native-probe-…/config> \
//!   KIMICODEBAR_KEYRING_SERVICE=<隔离service> KCB_PROBE_SCENARIO=partial \
//!   HTTPS_PROXY=http://127.0.0.1:9 HTTP_PROXY=http://127.0.0.1:9 \
//!   cargo test --release --locked --offline --features "tauri/custom-protocol native-probe" \
//!     --bin kimicodebar commands::native_probe_tests -- --nocapture --test-threads=1
//!
//! `KCB_PROBE_SCENARIO`：`partial`（不可达额外目录 + 失败保留旧值 + 陈旧 + 未配置 + 未归属下界）
//! 或 `measured-zero`（来源全部可达、今天无事件 → 实测零）。`KCB_PROBE_WRONG_EXPECT=1` 故意
//! 断言错误期望值，用于验证探针失败时退出码非零。`KCB_PROBE_OUT` 指定脱敏证据输出路径。

use std::sync::mpsc;
use std::time::Duration;

use tauri::{AppHandle, Manager, State, WebviewWindow};

use super::*;

struct ProbeSink(std::sync::Mutex<Option<mpsc::Sender<String>>>);

#[tauri::command]
fn probe_dom_snapshot(sink: State<'_, ProbeSink>, text: String) {
    if let Some(tx) = sink.0.lock().unwrap().as_ref() {
        let _ = tx.send(text);
    }
}

fn eval_on_main(app: &AppHandle, window: &WebviewWindow, js: &str) {
    let window = window.clone();
    let js = js.to_string();
    let (tx, rx) = mpsc::channel();
    app.run_on_main_thread(move || {
        let _ = tx.send(window.eval(&js));
    })
    .expect("事件循环应在运行");
    rx.recv_timeout(Duration::from_secs(5))
        .expect("eval 超时")
        .expect("eval 失败");
}

#[test]
#[allow(clippy::await_holding_lock)]
fn real_settings_health_probe() {
    let config_dir = std::env::var("KIMICODEBAR_CONFIG_DIR").expect("必须显式指定隔离配置目录");
    assert!(
        config_dir.contains("phase2-native-probe"),
        "拒绝在非隔离目录运行原生探针: {config_dir}"
    );
    let scenario = std::env::var("KCB_PROBE_SCENARIO").unwrap_or_else(|_| "partial".to_string());
    let wrong_expect = std::env::var("KCB_PROBE_WRONG_EXPECT").as_deref() == Ok("1");
    let out_path = std::env::var("KCB_PROBE_OUT")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|_| std::path::Path::new(&config_dir).join("probe-evidence.txt"));

    let (dom_tx, dom_rx) = mpsc::channel();
    let (result_tx, result_rx) = mpsc::channel();
    let mut context = tauri::generate_context!();
    context.config_mut().build.dev_url = None;
    let app = tauri::Builder::default()
        .any_thread()
        .manage(AppState::new())
        .manage(ProbeSink(std::sync::Mutex::new(Some(dom_tx))))
        .invoke_handler(tauri::generate_handler![
            open_settings,
            get_data_health,
            query_local_token_history,
            get_panel_state,
            get_local_usage,
            get_local_usage_preview,
            get_settings,
            list_accounts,
            get_credential_status,
            probe_dom_snapshot
        ])
        .build(context)
        .expect("构建真实 Wry 应用");

    let handle = app.handle().clone();
    let driver = std::thread::spawn(move || {
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let mut found = None;
            for _ in 0..50 {
                if let Some(win) = handle.get_webview_window("settings") {
                    found = Some(win);
                    break;
                }
                std::thread::sleep(Duration::from_millis(200));
            }
            let settings_win = found.expect("app.run setup 后应有 settings 窗口");

            // 真实刷新链路：读隔离凭据服务 → 死代理网络失败 → 保留旧值与成功时间 → 后台补扫
            let refreshed = tauri::async_runtime::block_on(super::refresh::do_refresh(&handle));
            assert!(!refreshed.loading, "整轮刷新结束必须复位 loading");
            // 等待后台补扫结算（scan 内部单航班 + 180s 节流，返回即最新完成视图）
            let _ = kimicodebar::local_usage::scan();

            // 真实设置入口：open_settings(section = "data-health")
            open_settings(handle.clone(), Some("data-health".to_string()));
            assert!(settings_win.is_visible().unwrap(), "设置窗应可见");

            let mut dom = String::new();
            for _ in 0..40 {
                eval_on_main(
                    &handle,
                    &settings_win,
                    r#"(() => {
                        const card = document.querySelector('.health-card');
                        const btn = document.querySelector('.health-card .collapse-head');
                        if (btn && btn.getAttribute('aria-expanded') !== 'true') {
                            btn.dispatchEvent(new MouseEvent('click', { bubbles: true, cancelable: true, view: window }));
                        }
                        const text = card && card.querySelectorAll('.health-row').length > 0
                            ? card.innerText
                            : 'WAITING';
                        window.__TAURI_INTERNALS__.invoke('probe_dom_snapshot', { text });
                    })()"#,
                );
                if let Ok(text) = dom_rx.recv_timeout(Duration::from_millis(250)) {
                    if text != "WAITING" {
                        dom = text;
                        break;
                    }
                }
            }
            assert!(!dom.is_empty(), "健康卡应在超时前渲染出来");

            let panel = handle.state::<AppState>().snapshot();
            let health = handle.state::<AppState>().data_health();
            let mut evidence = format!(
                "SCENARIO={scenario}\nPANEL_JSON={}\nHEALTH_JSON={}\n=== REAL WEBVIEW DATA HEALTH DOM ===\n{dom}\n=== END DOM ===\n",
                serde_json::to_string(&panel).unwrap(),
                serde_json::to_string(&health).unwrap()
            );
            std::fs::write(&out_path, &evidence).expect("写入探针证据");

            assert!(dom.contains("数据来源与健康状态"), "缺健康卡标题: {dom}");
            assert!(
                !dom.contains(":\\") && !dom.contains(":\\/") && !dom.contains("sk-kimi-"),
                "DOM 不得泄露路径或 key: {dom}"
            );
            match scenario.as_str() {
                "measured-zero" => {
                    assert_eq!(health.local.state, kimicodebar::local_usage::ScanStatus::Ok);
                    assert_eq!(health.local.unassigned.today_tokens, 0);
                    assert!(health.local.unassigned.measured);
                    let expected = if wrong_expect { "999" } else { "0" };
                    assert!(
                        dom.contains(&format!("{expected}\n今日"))
                            || dom.contains(&format!("{expected}\r\n今日")),
                        "实测零应显示 {expected} 而非 — 或 ≥0: {dom}"
                    );
                    assert!(!dom.contains("可能偏小"), "覆盖完整不得提示下界: {dom}");
                }
                "partial" => {
                    let expected_unassigned = if wrong_expect { "≥999" } else { "≥1.0K" };
                    assert_eq!(
                        health.local.state,
                        kimicodebar::local_usage::ScanStatus::Partial
                    );
                    assert!(!health.local.unassigned.measured);
                    assert_eq!(health.local.unassigned.week_tokens, 1_000);
                    assert!(
                        dom.contains(expected_unassigned),
                        "缺未归属下界 {expected_unassigned}: {dom}"
                    );
                    assert!(dom.contains("不可达"), "缺额外目录不可达: {dom}");
                    assert!(dom.contains("可能偏小"), "缺部分覆盖提示: {dom}");
                    assert!(
                        dom.contains("最近一次刷新失败（网络不可达），显示的是上次成功的数据"),
                        "缺失败保留旧值说明: {dom}"
                    );
                    assert!(dom.contains("已过期"), "缺陈旧状态: {dom}");
                    assert!(dom.contains("未配置"), "缺未配置状态: {dom}");
                    assert!(
                        dom.contains("不是合法 JSON 1 · 缺时间字段 1"),
                        "缺未识别日志分类: {dom}"
                    );
                }
                other => panic!("未知 KCB_PROBE_SCENARIO: {other}"),
            }
            let mut detail = String::new();
            for _ in 0..40 {
                eval_on_main(
                    &handle,
                    &settings_win,
                    r#"(() => {
                        const trigger = document.querySelector('.health-card button[aria-expanded]:not(.collapse-head)');
                        if (trigger?.getAttribute('aria-expanded') === 'false') trigger.click();
                        const history = document.querySelector('.usage-history');
                        const session = history?.querySelector('.usage-history-session');
                        if (session) session.click();
                        const text = history?.querySelector('.usage-history-model')
                            ? history.innerText : 'WAITING';
                        window.__TAURI_INTERNALS__.invoke('probe_dom_snapshot', { text });
                    })()"#,
                );
                if let Ok(text) = dom_rx.recv_timeout(Duration::from_millis(250)) {
                    if text != "WAITING" {
                        detail = text;
                        break;
                    }
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            assert!(
                dom.contains("历史数据库占用空间") && dom.contains("KB"),
                "历史数据库占用没有显示"
            );
            assert!(detail.contains("kimi-code/k3"), "缺真实用量模型: {detail}");
            assert!(detail.contains("仅本会话消耗"), "缺会话自身消耗: {detail}");
            assert!(
                !detail.contains("session_y") && !detail.contains("sk-kimi-"),
                "明细包含未脱敏字段"
            );
            evidence.push_str(&format!(
                "=== REAL WEBVIEW HISTORY DOM ===\n{detail}\n=== END DOM ===\n"
            ));
            std::fs::write(&out_path, evidence).expect("写入含消耗明细的探针证据");
        }));
        let _ = result_tx.send(outcome);
        handle.exit(0);
    });

    let exit_code = app.run_return(|_app, _event| {});
    assert_eq!(exit_code, 0, "事件循环退出码应为 0");
    driver.join().expect("驱动线程不应 panic");
    result_rx.recv().expect("驱动线程应回传结果").unwrap();
}
