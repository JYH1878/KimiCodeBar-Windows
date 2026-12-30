#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod cli;
mod commands;
mod desktop_runtime;
mod diagnostics;
mod hotkey;
mod logging;
mod panel;
mod polling;
mod tray;
mod widget;

use tauri::Manager;

fn main() {
    // 旧状态栏配置调用的兼容出口必须先于迁移、凭据、日志、单实例和 GUI；
    // 双参数同时出现也在此返回，保持旧 --statusline 的优先级。
    if let Some(code) = cli::maybe_run_legacy_statusline() {
        std::process::exit(code);
    }

    // 旧单账号数据 → 多账号的自动迁移必须先于 GUI 与 CLI --status（两者都读凭证）；
    // 幂等，失败只记日志（旧数据原样保留，下次启动重试）
    if let Err(e) = kimicodebar::migrate::migrate_legacy_to_accounts() {
        // 日志系统尚未初始化，这里只能落 stderr
        eprintln!("旧数据迁移失败（下次启动重试）: {e}");
    }

    // --status 必须先于一切 Tauri / 日志初始化：单实例插件会把第二个实例
    // 吞成"唤起已有面板"，一旦走进 Builder 就无法输出 JSON 退出
    if let Some(code) = cli::maybe_run() {
        std::process::exit(code);
    }

    desktop_runtime::install();
    tauri::Builder::default()
        // single-instance 需最先注册：第二个实例启动时把已有实例的主面板显示出来
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            panel::show_panel_for_second_instance(app);
        }))
        // 全局热键：面板可见则隐藏，不可见则按托盘定位显示（与左键点托盘一致）
        .plugin(
            tauri_plugin_global_shortcut::Builder::new()
                .with_handler(|app, _shortcut, event| {
                    if event.state != tauri_plugin_global_shortcut::ShortcutState::Pressed {
                        return;
                    }
                    let visible = app
                        .get_webview_window("main")
                        .is_some_and(|w| w.is_visible().unwrap_or(false));
                    if visible {
                        if let Some(window) = app.get_webview_window("main") {
                            let _ = panel::hide_main(&window);
                        }
                    } else {
                        panel::show_panel_for_second_instance(app);
                    }
                })
                .build(),
        )
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_autostart::init(
            tauri_plugin_autostart::MacosLauncher::LaunchAgent,
            None,
        ))
        .plugin(tauri_plugin_opener::init())
        // 自定义协议供面板背景图：大图（MB 级）走 IPC+CSS data URL 会断，
        // 协议零拷贝直出。处理器忽略请求路径、只服务 settings 里配置的那张图（无路径穿越面）
        .register_uri_scheme_protocol("kimibg", |_ctx, _req| {
            match kimicodebar::background::load() {
                Some((bytes, mime)) => tauri::http::Response::builder()
                    .header("Content-Type", mime)
                    // 同格式换图文件名不变，靠前端 URL 加版本 query 强制重拉，这里禁缓存兜底
                    .header("Cache-Control", "no-store")
                    .body(bytes)
                    .unwrap_or_else(|_| tauri::http::Response::new(Vec::new())),
                None => tauri::http::Response::builder()
                    .status(404)
                    .body(Vec::new())
                    .unwrap_or_else(|_| tauri::http::Response::new(Vec::new())),
            }
        })
        // 启动时从各账号 cache-<id>.json 预热最近一次配额（断网/未刷新也能展示）
        .manage(commands::AppState::new())
        .invoke_handler(tauri::generate_handler![
            commands::get_panel_state,
            commands::get_data_health,
            commands::query_local_token_history,
            commands::statistics::open_statistics,
            commands::statistics::statistics_overview,
            commands::statistics::statistics_page,
            commands::statistics::statistics_choices,
            commands::statistics::statistics_export,
            commands::statistics::statistics_policy,
            commands::statistics::statistics_set_policy,
            commands::statistics::statistics_preview_cleanup,
            commands::statistics::statistics_apply_cleanup,
            commands::set_panel_content_height,
            commands::get_usage_history,
            commands::get_local_usage,
            commands::get_local_usage_preview,
            commands::get_recent_usage,
            commands::zcode::get_zcode_status,
            commands::zcode::acknowledge_zcode_notices,
            commands::zcode::set_zcode_binding,
            commands::zcode::preview_zcode_backfill,
            commands::zcode::apply_zcode_backfill,
            commands::zcode::undo_zcode_backfill,
            commands::refresh_now,
            commands::check_update,
            commands::open_settings,
            commands::get_settings,
            commands::save_settings,
            commands::pause_global_hotkey,
            commands::resume_global_hotkey,
            commands::set_background_image,
            commands::clear_background_image,
            commands::set_background_preset,
            panel::set_panel_glass,
            commands::list_accounts,
            commands::add_account,
            commands::rename_account,
            commands::move_account,
            commands::reorder_accounts,
            commands::delete_account,
            commands::set_account_login_method,
            commands::set_account_glm_team,
            commands::set_api_key,
            commands::clear_api_key,
            commands::get_credential_status,
            commands::add_account_extra_key,
            commands::remove_account_extra_key,
            commands::set_web_token,
            commands::clear_web_token,
            commands::start_device_login,
            commands::cancel_device_login,
            commands::oauth_logout,
            commands::open_log_dir,
            commands::export_diagnostics,
            commands::export_usage_report,
            widget::get_widget_state,
            widget::get_widget_layout,
            widget::widget_start_drag,
            widget::widget_menu,
            widget::open_main_panel,
        ])
        .setup(|app| {
            // 日志必须最先初始化：之后所有埋点才有着落；失败退回 stderr，不 panic
            logging::init();
            tracing::info!("KimiCodeBar 启动 v{}", env!("CARGO_PKG_VERSION"));

            tray::setup(app.handle())?;

            // 按设置注册全局热键；被占用只告警，不阻断启动
            {
                let settings = kimicodebar::storage::load_settings().unwrap_or_default();
                if let Err(e) = hotkey::apply(app.handle(), settings.hotkey.as_deref()) {
                    tracing::warn!("{e}");
                }
            }

            // 以系统实际自启状态为准回写设置（用户可能在系统设置里手动关过）
            {
                use tauri_plugin_autostart::ManagerExt;
                if let Ok(enabled) = app.autolaunch().is_enabled() {
                    let mut settings = kimicodebar::storage::load_settings().unwrap_or_default();
                    if settings.autostart != enabled {
                        settings.autostart = enabled;
                        let _ = kimicodebar::storage::save_settings(&settings);
                    }
                }
            }

            // 后台轮询：立即刷一次，之后按设置间隔循环
            polling::start(app.handle().clone());

            // 桌面悬浮球：按设置懒创建（widget_enabled=true 才建窗口）
            widget::initialize(app);

            // 主面板失焦（点击到面板外）时自动隐藏
            if let Some(main_window) = app.get_webview_window("main") {
                let window = main_window.clone();
                main_window.on_window_event(move |event| {
                    if let tauri::WindowEvent::Focused(false) = event {
                        let _ = panel::hide_main(&window);
                    }
                });
            }

            // 设置窗口点关闭时只隐藏不销毁，保证能从托盘菜单再次打开
            if let Some(settings_window) = app.get_webview_window("settings") {
                let window = settings_window.clone();
                settings_window.on_window_event(move |event| {
                    if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                        api.prevent_close();
                        let _ = window.hide();
                    }
                });
            }

            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("error while running KimiCodeBar");
}
