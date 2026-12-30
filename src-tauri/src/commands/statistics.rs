//! Commands for the independent, disposable statistics webview. No new
//! renderer or analytic query is registered with the tray polling loop.
use kimicodebar::{i18n, local_usage::statistics as stats, storage};
use std::sync::{Arc, Mutex};
use tauri::{AppHandle, Emitter, Manager, WebviewWindow};

const LABEL: &str = "statistics";
static OPEN: Mutex<()> = Mutex::new(());

// Resource tables are per webview. A destroyed window can never invalidate
// a newly opened one with the same label, and no window handle is retained.
#[derive(Default)]
struct Reads(stats::Interactive);
impl tauri::Resource for Reads {}

fn reads(window: &WebviewWindow) -> Arc<Reads> {
    let mut table = window.resources_table();
    let existing = table
        .names()
        .find_map(|(id, _)| table.get::<Reads>(id).ok());
    existing.unwrap_or_else(|| {
        let owner = Arc::new(Reads::default());
        table.add_arc(Arc::clone(&owner));
        owner
    })
}

fn request_id(
    window: &WebviewWindow,
    request: &tauri::ipc::Request<'_>,
) -> Result<Option<u64>, stats::Error> {
    if window.label() != LABEL {
        return Err(stats::Error::Invalid);
    }
    request
        .headers()
        .get("x-kcb-report")
        .map(|header| {
            header
                .to_str()
                .ok()
                .and_then(|id| id.parse().ok())
                .ok_or(stats::Error::Invalid)
        })
        .transpose()
}

fn dimensions(work_area: Option<(f64, f64)>) -> (f64, f64) {
    let (width, height) = work_area.unwrap_or((1152., 836.));
    (
        (width - 32.).clamp(1., 1120.),
        (height - 76.).clamp(1., 760.),
    )
}

fn open_or_reuse<T>(
    existing: impl FnOnce() -> Option<T>,
    create: impl FnOnce() -> tauri::Result<T>,
    show: impl FnOnce(T) -> tauri::Result<()>,
) -> tauri::Result<()> {
    // Windows window creation dispatches to the main loop. Both lookup
    // and creation run on a blocking worker, never under a UI-thread lock.
    let _lock = OPEN.lock().unwrap_or_else(|e| e.into_inner());
    let window = match existing() {
        Some(w) => w,
        None => create()?,
    };
    show(window)
}

fn show_statistics(app: &AppHandle) -> tauri::Result<()> {
    open_or_reuse(
        || app.get_webview_window(LABEL),
        || {
            let settings = storage::load_settings().unwrap_or_default();
            let title = match i18n::resolve(settings.language.as_deref()) {
                i18n::Lang::Zh => "用量统计 · KimiCodeBar",
                i18n::Lang::En => "Usage statistics · KimiCodeBar",
            };
            let (width, height) = dimensions(app.primary_monitor()?.map(|m| {
                let size = m.work_area().size.to_logical::<f64>(m.scale_factor());
                (size.width, size.height)
            }));
            let window = tauri::WebviewWindowBuilder::new(
                app,
                LABEL,
                tauri::WebviewUrl::App("statistics.html".into()),
            )
            .title(title)
            .resizable(true)
            .visible(false)
            .inner_size(width, height)
            .min_inner_size(width.min(560.), height.min(420.))
            .center()
            .on_page_load(|window, load| {
                if matches!(load.event(), tauri::webview::PageLoadEvent::Started) {
                    reads(&window).0.reload();
                }
            })
            .build()?;
            let owner = reads(&window);
            window.on_window_event(move |event| {
                if matches!(event, tauri::WindowEvent::Destroyed) {
                    owner.0.close();
                }
            });
            Ok(window)
        },
        |window| {
            if window.is_minimized()? {
                window.unminimize()?;
            }
            super::ensure_window_onscreen(app, &window);
            window.show()?;
            window.set_focus()
            // Default close destroys this window. Do not attach the settings
            // window's hide-on-close handler or keep a strong global handle.
        },
    )
}

#[tauri::command]
pub async fn open_statistics(window: WebviewWindow) -> Result<(), stats::Error> {
    if !matches!(window.label(), "main" | "settings") {
        return Err(stats::Error::Invalid);
    }
    let app = window.app_handle().clone();
    tokio::task::spawn_blocking(move || show_statistics(&app))
        .await
        .map_err(|_| stats::Error::Unavailable)?
        .map_err(|_| stats::Error::Unavailable)
}

async fn run<T: Send + 'static>(
    window: &WebviewWindow,
    work: impl FnOnce() -> Result<T, stats::Error> + Send + 'static,
) -> Result<T, stats::Error> {
    if window.label() != LABEL {
        return Err(stats::Error::Invalid);
    }
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|_| stats::Error::Unavailable)?
}

#[tauri::command]
pub async fn statistics_overview(
    window: WebviewWindow,
    request: tauri::ipc::Request<'_>,
    filter: stats::Filter,
) -> Result<stats::Overview, stats::Error> {
    if let Some(id) = request_id(&window, &request)? {
        return reads(&window).0.overview(id, filter).await;
    }
    run(&window, move || stats::overview(filter)).await
}

#[tauri::command]
pub async fn statistics_page(
    window: WebviewWindow,
    request: tauri::ipc::Request<'_>,
    filter: stats::Filter,
    snapshot: stats::Snapshot,
    offset: u32,
) -> Result<stats::Page, stats::Error> {
    if let Some(id) = request_id(&window, &request)? {
        return reads(&window).0.page(id, filter, snapshot, offset).await;
    }
    run(&window, move || stats::page(filter, snapshot, offset)).await
}

#[tauri::command]
pub async fn statistics_choices(
    window: WebviewWindow,
    request: tauri::ipc::Request<'_>,
    filter: stats::Filter,
    snapshot: stats::Snapshot,
    dimension: stats::Dimension,
    offset: u32,
) -> Result<stats::Choices, stats::Error> {
    if let Some(id) = request_id(&window, &request)? {
        return reads(&window)
            .0
            .choices(id, filter, snapshot, dimension, offset)
            .await;
    }
    run(&window, move || {
        stats::choices(filter, snapshot, dimension, offset)
    })
    .await
}

#[tauri::command]
pub async fn statistics_export(
    window: WebviewWindow,
    filter: stats::Filter,
    snapshot: stats::Snapshot,
    format: stats::Format,
) -> Result<stats::Receipt, stats::Error> {
    run(&window, move || stats::export(filter, snapshot, format)).await
}

#[tauri::command]
pub async fn statistics_policy(window: WebviewWindow) -> Result<stats::Policy, stats::Error> {
    run(&window, stats::policy).await
}

#[tauri::command]
pub async fn statistics_set_policy(
    window: WebviewWindow,
    days: Option<u16>,
) -> Result<stats::Policy, stats::Error> {
    run(&window, move || stats::set_policy(days)).await
}

#[tauri::command]
pub async fn statistics_preview_cleanup(
    window: WebviewWindow,
    scope: stats::Scope,
) -> Result<stats::Preview, stats::Error> {
    run(&window, move || stats::preview(scope)).await
}

#[tauri::command]
pub async fn statistics_apply_cleanup(
    window: WebviewWindow,
    scope: stats::Scope,
    token: String,
) -> Result<u64, stats::Error> {
    let result = run(&window, move || stats::apply(scope, token)).await;
    if matches!(result, Ok(1..) | Err(stats::Error::CacheFailed)) {
        // The invoking dashboard already reloads after this reply.
        for label in ["main", "settings"] {
            if window
                .app_handle()
                .emit_to(label, "local-usage-updated", "history-cleared")
                .is_err()
            {
                tracing::warn!("Could not invalidate a local usage view");
            }
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    #[test]
    fn layout_respects_small_logical_work_areas() {
        assert_eq!(dimensions(None), (1120., 760.));
        assert_eq!(dimensions(Some((2560., 1320.))), (1120., 760.));
        assert_eq!(dimensions(Some((800., 550.))), (768., 474.));
        assert_eq!(dimensions(Some((520., 440.))), (488., 364.));
    }

    #[test]
    fn first_request_creates_followups_reuse_and_destroyed_windows_are_not_cached() {
        let registered = Cell::new(None);
        let builds = Cell::new(0);
        let shows = Cell::new(0);
        let open = || {
            open_or_reuse(
                || registered.get(),
                || {
                    builds.set(builds.get() + 1);
                    registered.set(Some(builds.get()));
                    Ok(builds.get())
                },
                |id| {
                    assert_eq!(Some(id), registered.get());
                    shows.set(shows.get() + 1);
                    Ok(())
                },
            )
            .unwrap()
        };
        assert_eq!((builds.get(), shows.get()), (0, 0));
        open();
        open();
        assert_eq!((builds.get(), shows.get()), (1, 2));
        registered.set(None);
        open();
        assert_eq!((builds.get(), shows.get()), (2, 3));
    }
}
