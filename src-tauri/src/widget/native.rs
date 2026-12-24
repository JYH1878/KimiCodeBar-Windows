//! Win32 moves the window once per gesture. Only the UI thread commits a drop
//! or changes the native frame; previews and hover never write settings.

use super::interaction::{
    center, drag_frame, drag_layout, drop_target, presentation, Hit, Hover, Point,
};
use super::*;
use std::time::Duration;
use tauri::PhysicalPosition;

type Bounds = (i32, i32, i32, i32);

#[derive(Debug)]
pub(super) struct Drag {
    origin: PhysicalPosition<i32>,
    held: Option<Bounds>,
}

/// At the end of a caption drag Windows can put the *transparent* top of
/// the stage back on-screen. At 125% this turned y=-116 into y=0, even
/// though the bar's visible center was at y=19. Keep the last held Y only
/// for that correction. Never replay an old X, size, or a cross-DPI jump.
fn drop_bounds(released: Bounds, held: Option<Bounds>, work_top: i32, screen_top: i32) -> Bounds {
    let (x, y, w, h) = released;
    if let Some((mx, my, mw, mh)) = held {
        if (y == work_top || y == screen_top) && (x, w, h) == (mx, mw, mh) && my < y && my + h > y {
            return (x, my, w, h);
        }
    }
    released
}

fn logical(bounds: Bounds, scale: f64) -> Rect {
    let (x, y, w, h) = bounds;
    (
        f64::from(x) / scale,
        f64::from(y) / scale,
        f64::from(w) / scale,
        f64::from(h) / scale,
    )
}

fn publish(window: &WebviewWindow, mut layout: WidgetLayout) -> WidgetLayout {
    {
        let mut lc = lifecycle_lock();
        layout.revision = lc.layout.revision;
        if lc.layout == layout || lc.destroy_pending {
            return lc.layout;
        }
        layout.revision += 1;
        lc.layout = layout;
    }
    if let Err(error) = window.emit_to(WIDGET_LABEL, "widget-layout", layout) {
        tracing::warn!("悬浮组件布局通知失败：{error}");
    }
    layout
}

fn resolve_anchor(
    window: &WebviewWindow,
    anchor: &WidgetAnchor,
    mode: storage::WidgetMode,
) -> Option<(Monitor, Point)> {
    let app = window.app_handle();
    let saved = app
        .available_monitors()
        .unwrap_or_default()
        .into_iter()
        .find(|m| matches_saved_monitor(anchor, m.name().map(String::as_str), work_area(m)));
    let remembered = saved.is_some();
    let monitor = saved.or_else(|| app.primary_monitor().ok().flatten())?;
    let area = work_area(&monitor);
    let (w, h) = rest_size(mode, anchor.edge);
    let position = anchor.position.filter(|_| remembered).unwrap_or((
        area.0 + area.2 - w - DEFAULT_MARGIN,
        area.1 + area.3 - h - DEFAULT_MARGIN,
    ));
    Some((monitor, position))
}

pub(super) fn restore(
    window: &WebviewWindow,
    anchor: &WidgetAnchor,
    mode: storage::WidgetMode,
    phase: Phase,
    from_details: bool,
) -> bool {
    let Some((monitor, position)) = resolve_anchor(window, anchor, mode) else {
        return false;
    };
    let (frame, layout) = presentation(
        work_area(&monitor),
        position,
        mode,
        anchor.edge,
        phase,
        from_details,
    );
    if !place_widget(window, &monitor, frame) {
        return false;
    }
    publish(window, layout);
    true
}

pub(super) fn sync_preferences(window: &WebviewWindow, settings: &storage::Settings) {
    let (layout, auto_dock, on_top, dragging) = {
        let lc = lifecycle_lock();
        (lc.layout, lc.auto_dock, lc.always_on_top, lc.drag.is_some())
    };
    if on_top != settings.widget_always_on_top {
        match window.set_always_on_top(settings.widget_always_on_top) {
            Ok(()) => lifecycle_lock().always_on_top = settings.widget_always_on_top,
            Err(error) => tracing::warn!("悬浮组件置顶设置失败：{error}"),
        }
    }
    if dragging {
        // Never interrupt the system move loop. The drop reads the latest mode.
        lifecycle_lock().auto_dock = settings.widget_auto_dock;
        return;
    }
    if layout.mode != settings.widget_mode || auto_dock != settings.widget_auto_dock {
        let anchor = WidgetAnchor::from(settings);
        if restore(
            window,
            &anchor,
            settings.widget_mode,
            Phase::rest(anchor.edge),
            false,
        ) {
            let mut lc = lifecycle_lock();
            lc.anchor = anchor;
            lc.auto_dock = settings.widget_auto_dock;
        }
    }
}

fn target_monitor(
    window: &WebviewWindow,
    rect: Bounds,
    pointer: Option<(i32, i32)>,
) -> Result<Monitor, String> {
    let (x, y, w, h) = rect;
    // If the user has already moved away, their current monitor is irrelevant.
    pointer
        .filter(|p| point_in_rect(*p, (x, y, x + w, y + h)))
        .and_then(|(x, y)| {
            window
                .monitor_from_point(f64::from(x), f64::from(y))
                .ok()
                .flatten()
        })
        .or_else(|| window.current_monitor().ok().flatten())
        .or_else(|| window.primary_monitor().ok().flatten())
        .ok_or_else(|| "Widget monitor is unavailable".into())
}

pub(super) fn begin_drag(window: &WebviewWindow) -> Result<WidgetLayout, String> {
    let (before, anchor, enabled) = {
        let lc = lifecycle_lock();
        if window.label() != WIDGET_LABEL || lc.destroy_pending || lc.menu_open {
            return Err("Widget is unavailable".into());
        }
        if lc.drag.is_some() {
            return Ok(lc.layout);
        }
        (lc.layout, lc.anchor.clone(), lc.auto_dock)
    };
    #[cfg(windows)]
    if !primary_button_down() {
        return Err("Primary button was released before dragging".into());
    }
    let bounds = physical_window_rect(window)?;
    let pointer = physical_cursor_position();
    let monitor = target_monitor(window, bounds, pointer)?;
    let scale = monitor.scale_factor();
    let source = logical(bounds, scale);
    let grab = pointer
        .map(|(x, y)| (f64::from(x) / scale, f64::from(y) / scale))
        .unwrap_or_else(|| center(source));
    let frame = drag_frame(source, grab, before.mode);
    let begin = || -> Result<WidgetLayout, String> {
        if !place_widget(window, &monitor, frame) {
            return Err("Could not prepare widget drag".into());
        }
        let (x, y, _, _) = physical_window_rect(window)?;
        let origin = PhysicalPosition::new(x, y);
        lifecycle_lock().drag = Some(Drag { origin, held: None });
        tracing::debug!("widget-drag-start：origin={origin:?}");
        start_system_drag(window)?;
        Ok(publish(
            window,
            drag_layout(frame, work_area(&monitor), before.mode, enabled),
        ))
    };
    let result = begin();
    if result.is_err() {
        lifecycle_lock().drag = None;
        restore(
            window,
            &anchor,
            before.mode,
            Phase::rest(anchor.edge),
            false,
        );
    }
    result
}

fn preview(window: &WebviewWindow, layout: WidgetLayout, enabled: bool) -> Result<(), String> {
    let bounds = physical_window_rect(window)?;
    if let Some(drag) = &mut lifecycle_lock().drag {
        drag.held = Some(bounds);
    }
    let monitor = target_monitor(window, bounds, physical_cursor_position())?;
    let frame = logical(bounds, monitor.scale_factor());
    publish(
        window,
        drag_layout(frame, work_area(&monitor), layout.mode, enabled),
    );
    Ok(())
}

fn settle(window: &WebviewWindow, drag: Drag) -> Result<(), String> {
    let released = physical_window_rect(window)?;
    let mut settings = storage::load_settings()?;
    let mode = settings.widget_mode;
    if !settings.widget_enabled || drag.origin == PhysicalPosition::new(released.0, released.1) {
        // Escape, no movement or a cancelled capture: restore the saved anchor.
        let anchor = WidgetAnchor::from(&settings);
        if !restore(window, &anchor, mode, Phase::rest(anchor.edge), false) {
            return Err("Could not restore the widget".into());
        }
        let mut lc = lifecycle_lock();
        lc.anchor = anchor;
        lc.auto_dock = settings.widget_auto_dock;
        return Ok(());
    }
    let pointer = physical_cursor_position();
    let monitor = target_monitor(window, released, pointer)?;
    let bounds = drop_bounds(
        released,
        drag.held,
        monitor.work_area().position.y,
        monitor.position().y,
    );
    let (x, y, w, h) = bounds;
    let scale = monitor.scale_factor();
    let source = logical(bounds, scale);
    let area = work_area(&monitor);
    let (rest, edge) = drop_target(source, area, mode, settings.widget_auto_dock);
    let phase = if edge.is_some() {
        Phase::Docking
    } else {
        Phase::Compact
    };
    let (frame, mut layout) = presentation(area, (rest.0, rest.1), mode, edge, phase, false);
    if edge.is_some() {
        let (sx, sy) = center(source);
        let (tx, ty) = center(frame);
        layout.offset = (sx - tx, sy - ty);
    }
    if !place_widget(window, &monitor, frame) {
        return Err("Could not place the widget".into());
    }
    settings.widget_x = Some(rest.0);
    settings.widget_y = Some(rest.1);
    settings.widget_monitor = monitor.name().cloned();
    settings.widget_dock_edge = edge.map(str::to_owned);
    storage::save_settings(&settings)?;
    {
        let mut lc = lifecycle_lock();
        lc.anchor = WidgetAnchor::from(&settings);
        lc.auto_dock = settings.widget_auto_dock;
    }
    publish(window, layout);
    tracing::info!(
        "widget-drag-write：物理矩形=({x},{y},{w},{h}) 指针={pointer:?} 显示器={:?} DPI={scale} 逻辑锚点=({},{}) 贴边={edge:?}，位置已落盘",
        settings.widget_monitor, rest.0, rest.1
    );
    Ok(())
}

fn finish_drag(window: &WebviewWindow) {
    if primary_button_down() {
        return;
    }
    let Some(drag) = lifecycle_lock().drag.take() else {
        return;
    };
    if let Err(error) = settle(window, drag) {
        tracing::warn!("悬浮组件拖动收尾失败，恢复原位置：{error}");
        let (mode, anchor) = {
            let lc = lifecycle_lock();
            (lc.layout.mode, lc.anchor.clone())
        };
        if !restore(window, &anchor, mode, Phase::rest(anchor.edge), false) {
            // Keep a failed placement draggable, even while a monitor disappears.
            publish(
                window,
                WidgetLayout {
                    mode,
                    ..WidgetLayout::INITIAL
                },
            );
        }
    }
}

fn hit_at(window: &WebviewWindow, layout: WidgetLayout) -> Option<Hit> {
    let (x, y, w, h) = physical_window_rect(window).ok()?;
    let (px, py) = physical_cursor_position()?;
    Some(layout.hit((px - x, py - y), (w, h)))
}

enum Action {
    Preview,
    Release,
    Present(Phase, Hit),
}

/// Only schedule work on the UI thread on a change. Never hold the lifecycle
/// lock across HWND calls: a resize can synchronously dispatch window messages.
async fn dispatch(window: &WebviewWindow, generation: u64, layout: WidgetLayout, action: Action) {
    let ui = window.clone();
    let (done, ack) = tokio::sync::oneshot::channel();
    let queued = window.run_on_main_thread(move || {
        let (anchor, enabled) = {
            let lc = lifecycle_lock();
            if lc.generation != generation
                || lc.destroy_pending
                || lc.menu_open
                || lc.layout.revision != layout.revision
            {
                return;
            }
            (lc.anchor.clone(), lc.auto_dock)
        };
        match action {
            Action::Preview if primary_button_down() => {
                if let Err(error) = preview(&ui, layout, enabled) {
                    tracing::debug!("预览贴边失败：{error}");
                }
            }
            Action::Preview | Action::Release => finish_drag(&ui),
            Action::Present(next, expected) => {
                // The cursor might have moved while waiting for the UI thread.
                if !matches!(layout.phase, Phase::Docking | Phase::Revealing)
                    && (primary_button_down() || hit_at(&ui, layout) != Some(expected))
                {
                    return;
                }
                let from_details = next == Phase::Docking && layout.phase == Phase::Details;
                restore(&ui, &anchor, layout.mode, next, from_details);
            }
        }
        let _ = done.send(());
    });
    if queued.is_ok() {
        let _ = ack.await;
    }
}

/// Sample the real cursor instead of the WebView's synthetic enter/leave on
/// resize. The fast cadence and monitor queries are only needed during a drag.
#[cfg(windows)]
pub(super) fn watch(window: WebviewWindow, generation: u64) {
    let Ok(handle) = window.hwnd() else {
        return;
    };
    let hwnd = handle.0 as isize;
    // A short final movement can occur between two preview samples.
    window.on_window_event(move |event| {
        if !matches!(event, tauri::WindowEvent::Moved(_)) || !primary_button_down() {
            return;
        }
        let Ok(bounds) = hwnd_bounds(hwnd) else {
            return;
        };
        let mut lc = lifecycle_lock();
        if lc.generation == generation {
            if let Some(drag) = &mut lc.drag {
                drag.held = Some(bounds);
            }
        }
    });
    tauri::async_runtime::spawn(async move {
        let mut interactive = true;
        let mut hover = Hover::default();
        let mut last_drag = None;
        let mut interval = tokio::time::interval(Duration::from_millis(30));
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            if last_drag.is_some() {
                tokio::time::sleep(Duration::from_millis(12)).await;
            } else {
                interval.tick().await;
            }
            if WIDGET_INSTANCE_SEQ.load(Ordering::SeqCst) != generation
                || window
                    .app_handle()
                    .get_webview_window(WIDGET_LABEL)
                    .is_none()
            {
                return;
            }
            let (layout, menu_open, auto_dock) = {
                let lc = lifecycle_lock();
                if lc.destroy_pending {
                    continue;
                }
                (lc.layout, lc.menu_open, lc.auto_dock)
            };
            if menu_open {
                hover = Hover::default();
                continue;
            }
            let down = primary_button_down();
            let (next, action) = if layout.phase == Phase::Dragging {
                let action = if !down {
                    Some(Action::Release)
                } else {
                    let sample = (
                        hwnd_bounds(hwnd).ok(),
                        physical_cursor_position(),
                        auto_dock,
                    );
                    let changed = last_drag != Some(sample);
                    last_drag = Some(sample);
                    (changed && (auto_dock || layout.edge.is_some())).then_some(Action::Preview)
                };
                (true, action)
            } else {
                last_drag = None;
                // SAFETY: Queries only, scoped to the live widget generation.
                let visible = unsafe {
                    windows_sys::Win32::UI::WindowsAndMessaging::IsWindowVisible(hwnd as _)
                } != 0;
                let (hit, cursor) = if visible {
                    let (Ok((x, y, w, h)), Some((px, py))) =
                        (hwnd_bounds(hwnd), physical_cursor_position())
                    else {
                        continue;
                    };
                    (layout.hit((px - x, py - y), (w, h)), (px, py))
                } else {
                    (Hit::Outside, (0, 0))
                };
                let next = hit != Hit::Outside || (interactive && down);
                let action = hover
                    .advance(layout, hit, down, cursor, Instant::now())
                    .map(|phase| Action::Present(phase, hit));
                (next, action)
            };
            if next != interactive && set_window_transparent(hwnd, !next) {
                match window.set_ignore_cursor_events(!next) {
                    Ok(()) => interactive = next,
                    Err(error) => tracing::debug!("悬浮组件指针命中状态切换失败：{error}"),
                }
            }
            if let Some(action) = action {
                dispatch(&window, generation, layout, action).await;
            }
        }
    });
}

#[cfg(not(windows))]
pub(super) fn watch(_window: WebviewWindow, _generation: u64) {}

#[cfg(test)]
mod tests {
    use super::*;
    use storage::WidgetMode;

    #[test]
    fn the_top_preview_survives_windows_repositioning_the_caption_at_drop() {
        let held = (1672, -116, 240, 270);
        let released = (1672, 0, 240, 270);
        let area = (0., 0., 2048., 1104.);
        let mode = WidgetMode::Bar;
        assert_eq!(
            drag_layout(logical(held, 1.25), area, mode, true).edge,
            Some("top")
        );
        assert_eq!(
            drop_target(logical(released, 1.25), area, mode, true).1,
            None
        );
        let actual = drop_bounds(released, Some(held), 0, 0);
        let (target, edge) = drop_target(logical(actual, 1.25), area, mode, true);
        assert_eq!(edge, Some("top"));
        assert_eq!(physical_widget_rect(target, 1.25), (1737, 0, 110, 15));
        assert_eq!(
            drop_target(logical(actual, 1.25), area, mode, false).1,
            None
        );
    }

    #[test]
    fn mixed_dpi_round_trip_uses_the_released_window_and_a_stable_strip_anchor() {
        // Primary 2560x1440 at 125%, secondary on the left at 200%.
        // Each source is the physical movement stage, before shrinking.
        let primary = (0., 0., 2048., 1104.);
        let secondary = (-1280., 0., 1280., 752.);
        let mode = WidgetMode::Ball;
        let mut old = Some((417, -105, 120, 310));
        for (area, scale, raw, edge, expected) in [
            (
                secondary,
                2.,
                (-1120, 304, 192, 496),
                None,
                (-1120, 456, 192, 192),
            ),
            (
                primary,
                1.25,
                (714, 371, 120, 310),
                None,
                (714, 466, 120, 120),
            ),
            (
                secondary,
                2.,
                (-135, 342, 192, 496),
                Some("right"),
                (-24, 502, 24, 176),
            ),
            (
                primary,
                1.25,
                (-32, 344, 120, 310),
                Some("left"),
                (0, 444, 15, 110),
            ),
        ] {
            let held = drop_bounds(raw, old, 0, 0);
            let source = logical(held, scale);
            let (rest, actual) = drop_target(source, area, mode, true);
            assert_eq!(actual, edge);
            assert_eq!(physical_widget_rect(rest, scale), expected);
            let (restarted, _) =
                presentation(area, (rest.0, rest.1), mode, edge, Phase::rest(edge), false);
            assert_eq!(physical_widget_rect(restarted, scale), expected);
            old = Some(raw);
        }
    }

    #[test]
    fn stale_move_cannot_override_a_new_screen_or_a_non_clamped_position() {
        let released = (1672, 0, 240, 270);
        for stale in [
            None,
            Some((1671, -116, 240, 270)),
            Some((1672, -116, 192, 216)),
            Some((1672, -301, 240, 270)),
            Some((1672, 20, 240, 270)),
        ] {
            assert_eq!(drop_bounds(released, stale, 0, 0), released);
        }
        let free = (1672, 1, 240, 270);
        assert_eq!(drop_bounds(free, Some((1672, -116, 240, 270)), 0, 0), free);
        let shifted = (-800, -50, 120, 310);
        assert_eq!(
            drop_bounds((-800, 40, 120, 310), Some(shifted), 40, 0),
            shifted
        );
    }
}
