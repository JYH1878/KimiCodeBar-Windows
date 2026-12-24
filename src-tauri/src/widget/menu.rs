//! Widget-only shortcuts. Do not send a whole settings form or re-register
//! hotkeys / autostart for a check item in this menu.
use super::*;
use crate::commands::{self, AppSettings};
use kimicodebar::i18n::{resolve, Lang};
use tauri::menu::{CheckMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem};

const REFRESH: &str = "widget-refresh";
const PANEL: &str = "widget-panel";
const DOCK: &str = "widget-dock";
const TOP: &str = "widget-top";
const SETTINGS: &str = "widget-settings";
const HIDE: &str = "widget-hide";

fn build(window: &WebviewWindow, settings: &storage::Settings) -> tauri::Result<Menu<tauri::Wry>> {
    let zh = resolve(settings.language.as_deref()) == Lang::Zh;
    let label = |cn: &'static str, en: &'static str| if zh { cn } else { en };
    let item = |id, text| MenuItem::with_id(window, id, text, true, None::<&str>);
    let check =
        |id, text, value| CheckMenuItem::with_id(window, id, text, true, value, None::<&str>);
    let refresh = item(REFRESH, label("刷新用量", "Refresh usage"))?;
    let panel = item(PANEL, label("打开用量面板", "Open usage panel"))?;
    let dock = check(
        DOCK,
        label("自动贴边", "Dock automatically"),
        settings.widget_auto_dock,
    )?;
    let top = check(
        TOP,
        label("始终置顶", "Always on top"),
        settings.widget_always_on_top,
    )?;
    let preferences = item(SETTINGS, label("悬浮组件设置…", "Widget settings…"))?;
    let hide = item(HIDE, label("本次隐藏", "Hide for this session"))?;
    Menu::with_items(
        window,
        &[
            &refresh,
            &panel,
            &PredefinedMenuItem::separator(window)?,
            &dock,
            &top,
            &preferences,
            &PredefinedMenuItem::separator(window)?,
            &hide,
        ],
    )
}

pub(super) async fn show(window: WebviewWindow) -> Result<(), String> {
    let generation = {
        let mut lc = lifecycle_lock();
        if window.label() != WIDGET_LABEL || lc.destroy_pending || lc.drag.is_some() || lc.menu_open
        {
            return Err("Widget is unavailable".into());
        }
        lc.menu_open = true;
        lc.generation
    };
    // On Windows popup_menu waits for the native tracking loop to end. Pause
    // the hover clock while the user is choosing an item (even after 2s).
    let result = tauri::async_runtime::spawn_blocking(move || {
        let settings = storage::load_settings()?;
        let menu = build(&window, &settings).map_err(|e| e.to_string())?;
        window.popup_menu(&menu).map_err(|e| e.to_string())
    })
    .await;
    let mut lc = lifecycle_lock();
    if lc.generation == generation {
        lc.menu_open = false;
    }
    result.map_err(|e| e.to_string())?
}

fn toggle(settings: &mut storage::Settings, id: &str) {
    match id {
        DOCK => settings.widget_auto_dock = !settings.widget_auto_dock,
        TOP => settings.widget_always_on_top = !settings.widget_always_on_top,
        _ => {}
    }
}

fn update(app: &AppHandle, id: &str) -> Result<(), String> {
    let mut settings = storage::load_settings()?;
    toggle(&mut settings, id);
    storage::save_settings(&settings)?;
    spawn_reconcile(app);
    let _ = app.emit("settings-changed", AppSettings::from(settings));
    Ok(())
}

pub(super) fn handle(window: &tauri::Window, event: MenuEvent) {
    let app = window.app_handle();
    match event.id().as_ref() {
        REFRESH => {
            let app = app.clone();
            tauri::async_runtime::spawn(async move {
                commands::do_refresh(&app).await;
            });
        }
        PANEL => open_main_panel(app.clone()),
        id @ (TOP | DOCK) => {
            if let Err(error) = update(app, id) {
                tracing::warn!("悬浮组件设置保存失败：{error}");
            }
        }
        SETTINGS => commands::open_settings(app.clone(), Some("widget".into())),
        HIDE => {
            HIDDEN_THIS_RUN.store(true, Ordering::SeqCst);
            spawn_reconcile(app);
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn menu_switches_only_change_the_requested_preference() {
        let original = storage::Settings {
            widget_enabled: true,
            widget_dock_edge: Some("right".to_owned()),
            widget_x: Some(111.0),
            widget_y: Some(987.0),
            ..Default::default()
        };
        let mut next = original.clone();
        toggle(&mut next, DOCK);
        assert!(!next.widget_auto_dock && next.widget_always_on_top && next.widget_auto_hide);
        toggle(&mut next, TOP);
        assert!(!next.widget_auto_dock && !next.widget_always_on_top);
        toggle(&mut next, TOP);
        toggle(&mut next, DOCK);
        toggle(&mut next, HIDE);
        assert_eq!(next, original);
    }
}
