//! Geometry and timing for one native window. Presentation never changes the
//! saved anchor. The drag preview and the final drop use the same calculation.
use std::time::{Duration, Instant};

use super::{dragged_anchor, free_size, point_in_rect, widget_rect, Rect, DOCK_SIZE, RAIL_SIZE};
use kimicodebar::storage::WidgetMode;
use serde::Serialize;

pub(super) type Point = (f64, f64);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum Phase {
    #[default]
    Compact,
    Details,
    Strip,
    Revealing,
    Docking,
    Dragging,
}

impl Phase {
    pub(super) fn rest(edge: Option<&str>) -> Self {
        if edge.is_some() {
            Self::Strip
        } else {
            Self::Compact
        }
    }
}

/// Values here are local to the webview. Only the native side chooses a monitor,
/// places the HWND, or persists positions. See WidgetLayout in src/types.ts.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct WidgetLayout {
    pub(super) revision: u64,
    pub(super) mode: WidgetMode,
    pub(super) phase: Phase,
    pub(super) edge: Option<&'static str>,
    pub(super) strip: Option<Point>,
    pub(super) offset: Point,
    pub(super) from_details: bool,
}

impl WidgetLayout {
    pub(super) const INITIAL: Self = Self {
        revision: 0,
        mode: WidgetMode::Ball,
        phase: Phase::Compact,
        edge: None,
        strip: None,
        offset: (0.0, 0.0),
        from_details: false,
    };

    pub(super) fn logical_size(&self) -> Point {
        match self.phase {
            Phase::Strip => super::rest_size(self.mode, self.edge),
            Phase::Dragging => drag_size(self.mode),
            Phase::Details => RAIL_SIZE,
            Phase::Docking if self.from_details => RAIL_SIZE,
            _ if matches!(self.edge, Some("left" | "right")) => {
                let (w, h) = free_size(self.mode);
                (w, h.max(DOCK_SIZE.1))
            }
            _ => free_size(self.mode),
        }
    }

    /// Only the body opens details. Keep the old strip reachable while moving
    /// across the transparent margin, including at clamped screen corners.
    pub(super) fn hit(&self, point: (i32, i32), size: (i32, i32)) -> Hit {
        let (width, height) = self.logical_size();
        let inside = |(x, y, w, h): Rect| {
            let px = |v: f64| (v * f64::from(size.0) / width).round() as i32;
            let py = |v: f64| (v * f64::from(size.1) / height).round() as i32;
            point_in_rect(point, (px(x), py(y), px(x + w), py(y + h)))
        };
        if self.phase == Phase::Dragging {
            return Hit::Body;
        }
        if self.phase == Phase::Strip {
            return if point_in_rect(point, (0, 0, size.0, size.1)) {
                Hit::Handle
            } else {
                Hit::Outside
            };
        }
        let (w, h) = if self.phase == Phase::Details || self.from_details {
            (152.0, 84.0)
        } else {
            body_size(self.mode)
        };
        let (pad_x, pad_y) = ((width - w) / 2.0, (height - h) / 2.0);
        if let (Some(edge), Some((x, y))) = (self.edge, self.strip) {
            let (sw, sh) = super::rest_size(self.mode, self.edge);
            if inside((x, y, sw, sh)) {
                return Hit::Handle;
            }
            // The compact bar has 20px of side padding, wider than the strip.
            if pad_x > sw
                && matches!(edge, "left" | "right")
                && inside((
                    if edge == "left" { sw } else { width - pad_x },
                    pad_y,
                    pad_x - sw,
                    h,
                ))
            {
                return Hit::Handle;
            }
        }
        if inside((pad_x, pad_y, w, h)) {
            Hit::Body
        } else {
            Hit::Outside
        }
    }
}

pub(super) fn center(rect: Rect) -> Point {
    (rect.0 + rect.2 / 2.0, rect.1 + rect.3 / 2.0)
}

fn body_size(mode: WidgetMode) -> Point {
    match mode {
        WidgetMode::Ball => (72.0, 72.0),
        WidgetMode::Bar => (152.0, 40.0),
    }
}

/// Keep enough transparent space during the gesture for a full 88px preview
/// even when the grab is off-center and the strip is clamped into a corner.
fn drag_size(mode: WidgetMode) -> Point {
    (free_size(mode).0, 2.0 * DOCK_SIZE.1 + body_size(mode).1)
}

/// A detail card or a strip must never become the shape dragged across the
/// desktop. Keep the grab on the body when it fits, otherwise bring it under
/// the pointer. Never use this start point to infer the final drop coordinates.
pub(super) fn drag_frame(rect: Rect, pointer: Point, mode: WidgetMode) -> Rect {
    let (x, y) = center(rect);
    let (bw, bh) = body_size(mode);
    let (w, h) = drag_size(mode);
    let grab = |d: f64, extent: f64| d.clamp(4.0 - extent / 2.0, extent / 2.0 - 4.0);
    (
        pointer.0 - grab(pointer.0 - x, bw) - w / 2.0,
        pointer.1 - grab(pointer.1 - y, bh) - h / 2.0,
        w,
        h,
    )
}

/// Side reach includes the 10px gap next to the visible face. At the top
/// the face reaches the boundary itself. Horizontal edges win in corners.
pub(super) fn drag_edge(
    bounds: Rect,
    area: Rect,
    mode: WidgetMode,
    enabled: bool,
) -> Option<&'static str> {
    if !enabled {
        return None;
    }
    let (cx, cy) = center(bounds);
    let (left, right) = (cx - area.0, area.0 + area.2 - cx);
    let reach = match mode {
        WidgetMode::Ball => (46.0, 35.0),
        WidgetMode::Bar => (86.0, 20.0),
    };
    if left.min(right) <= reach.0 {
        Some(if left <= right { "left" } else { "right" })
    } else if cy - area.1 <= reach.1 {
        Some("top")
    } else {
        None
    }
}

pub(super) fn drop_target(
    bounds: Rect,
    area: Rect,
    mode: WidgetMode,
    enabled: bool,
) -> (Rect, Option<&'static str>) {
    let edge = drag_edge(bounds, area, mode, enabled);
    let anchor = dragged_anchor(bounds, mode, edge);
    (widget_rect(area, anchor, mode, edge, false), edge)
}

pub(super) fn drag_layout(
    bounds: Rect,
    area: Rect,
    mode: WidgetMode,
    enabled: bool,
) -> WidgetLayout {
    let (rest, edge) = drop_target(bounds, area, mode, enabled);
    WidgetLayout {
        phase: Phase::Dragging,
        mode,
        edge,
        strip: edge.map(|_| (rest.0 - bounds.0, rest.1 - bounds.1)),
        ..WidgetLayout::INITIAL
    }
}

/// Use one transparent stage for both animation layers. After the slide, the
/// native window shrinks to the original strip. The same anchor survives both.
pub(super) fn presentation(
    area: Rect,
    position: Point,
    mode: WidgetMode,
    edge: Option<&'static str>,
    phase: Phase,
    from_details: bool,
) -> (Rect, WidgetLayout) {
    let rest = widget_rect(area, position, mode, edge, false);
    let anchor = (rest.0, rest.1);
    let mut layout = WidgetLayout {
        mode,
        edge,
        phase,
        from_details,
        ..WidgetLayout::INITIAL
    };
    let frame = if phase == Phase::Strip {
        rest
    } else if phase == Phase::Details || from_details {
        widget_rect(area, anchor, mode, edge, true)
    } else if let Some(side) = edge {
        let (w, h) = layout.logical_size();
        let (w, h) = (w.min(area.2), h.min(area.3));
        let (cx, cy) = center(rest);
        let x = match side {
            "left" => area.0,
            "right" => area.0 + area.2 - w,
            _ => (cx - w / 2.0).clamp(area.0, (area.0 + area.2 - w).max(area.0)),
        };
        let y = if side == "top" {
            area.1
        } else {
            (cy - h / 2.0).clamp(area.1, (area.1 + area.3 - h).max(area.1))
        };
        (x, y, w, h)
    } else {
        rest
    };
    layout.strip = edge.map(|_| (rest.0 - frame.0, rest.1 - frame.1));
    (frame, layout)
}

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub(super) enum Hit {
    Outside,
    Handle,
    Body,
}

const HOVER: Duration = Duration::from_millis(300);
const RETRACT: Duration = Duration::from_secs(2);
const SLIDE: Duration = Duration::from_millis(500);

/// One clock, sampled from real screen positions. WebView2 can synthesize
/// enter/leave events when resizing, and the moving HWND can swallow mouseup.
#[derive(Default)]
pub(super) struct Hover {
    pending: Option<(u64, Phase, Instant)>,
    dropped_at: Option<(i32, i32)>,
}

impl Hover {
    pub(super) fn advance(
        &mut self,
        layout: WidgetLayout,
        hit: Hit,
        held: bool,
        cursor: (i32, i32),
        now: Instant,
    ) -> Option<Phase> {
        use Phase::*;
        // Screen coordinates do not change when the HWND contracts. A real
        // movement along the strip should wake it without having to leave first.
        if hit != Hit::Handle
            || self
                .dropped_at
                .is_some_and(|(x, y)| x.abs_diff(cursor.0) > 2 || y.abs_diff(cursor.1) > 2)
        {
            self.dropped_at = None;
        }
        let (target, delay) = match layout.phase {
            Docking => {
                // A stationary release directly over the strip is not re-entry.
                if self.pending.map(|v| v.0) != Some(layout.revision) {
                    self.dropped_at = (hit == Hit::Handle).then_some(cursor);
                }
                (Strip, SLIDE)
            }
            Revealing => (Compact, SLIDE),
            Strip if !held && hit == Hit::Handle && self.dropped_at.is_none() => {
                (Revealing, Duration::ZERO)
            }
            Compact if !held && hit == Hit::Body => (Details, HOVER),
            Compact | Details if !held && hit == Hit::Outside && layout.edge.is_some() => {
                (Docking, RETRACT)
            }
            Details if !held && hit == Hit::Outside => (Compact, RETRACT),
            _ => {
                self.pending = None;
                return None;
            }
        };
        let deadline = match self.pending {
            Some((rev, phase, end)) if rev == layout.revision && phase == target => end,
            _ => {
                let end = now + delay;
                self.pending = Some((layout.revision, target, end));
                end
            }
        };
        (now >= deadline).then_some(target)
    }
}

#[cfg(test)]
mod tests;
