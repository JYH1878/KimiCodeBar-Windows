//! Keep the original absolute frame deadlines. Coarse Windows Sleep can
//! overrun a 4 ms frame. Reuse one private high-resolution timer during
//! the animation and keep the original spin fallback on unsupported hosts.
#[cfg(any(windows, test))]
use std::time::Duration;
use std::time::Instant;

#[cfg(windows)]
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
#[cfg(windows)]
use windows_sys::Win32::System::Threading::{
    CreateWaitableTimerExW, SetWaitableTimer, WaitForSingleObject,
    CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, SYNCHRONIZATION_SYNCHRONIZE, TIMER_MODIFY_STATE,
};

pub(super) struct FrameWait {
    #[cfg(windows)]
    timer: Option<OwnedHandle>,
}

impl FrameWait {
    pub(super) fn new() -> Self {
        #[cfg(windows)]
        let timer = unsafe {
            // SAFETY: Unnamed, non-inheritable synchronization timer. The
            // only successful handle is closed by OwnedHandle on every exit.
            let raw = CreateWaitableTimerExW(
                std::ptr::null(),
                std::ptr::null(),
                CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
                SYNCHRONIZATION_SYNCHRONIZE | TIMER_MODIFY_STATE,
            );
            (!raw.is_null()).then(|| OwnedHandle::from_raw_handle(raw))
        };
        Self {
            #[cfg(windows)]
            timer,
        }
    }

    pub(super) fn until(&self, deadline: Instant) {
        #[cfg(windows)]
        if let Some(handle) = &self.timer {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if let Some(due) = due_time(remaining) {
                // SAFETY: Relative, single shot, no callbacks and no system
                // wake request. A failed wait leaves the absolute deadline intact.
                unsafe {
                    let timer = handle.as_raw_handle();
                    if SetWaitableTimer(timer, &due, 0, None, std::ptr::null(), 0) != 0 {
                        WaitForSingleObject(timer, 8);
                    }
                }
            }
        }
        while Instant::now() < deadline {
            std::hint::spin_loop();
        }
    }
}

#[cfg(any(windows, test))]
fn due_time(remaining: Duration) -> Option<i64> {
    // Negative units of 100 ns are relative. Leave a short final margin
    // for the scheduler and avoid programming an absolute zero time.
    const MARGIN: Duration = Duration::from_micros(1000);
    let ticks = i64::try_from(remaining.checked_sub(MARGIN)?.as_nanos() / 100).ok()?;
    (ticks > 0).then_some(-ticks)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relative_timer_never_rounds_late_or_waits_on_expired_deadlines() {
        assert_eq!(due_time(Duration::ZERO), None);
        assert_eq!(due_time(Duration::from_micros(1000)), None);
        assert_eq!(due_time(Duration::from_nanos(1_000_099)), None);
        assert_eq!(due_time(Duration::from_nanos(1_000_100)), Some(-1));
        assert_eq!(due_time(Duration::from_millis(4)), Some(-30_000));
        assert_eq!(due_time(Duration::MAX), None);
    }

    #[test]
    fn frame_deadlines_remain_absolute_even_after_a_delay() {
        let pace = FrameWait::new();
        let start = Instant::now();
        for i in 0..=4 {
            let target = start + Duration::from_millis(super::super::RESIZE_FRAME_MS * i);
            pace.until(target);
            assert!(Instant::now() >= target);
        }
    }

    #[test]
    fn reversing_a_resize_after_monitor_changes_keeps_physical_width_and_bounds() {
        use super::super::{
            anchored_panel_pos, ease_out_cubic, frame_height_px, MonitorGeom, TrayRect, EDGE_MARGIN,
        };
        for (x, y, w, h, scale, width) in [
            (-1920, -120, 1920, 1080, 1.25, 450),
            (0, 0, 2560, 1600, 2.0, 720),
            (-1920, -120, 1920, 1080, 1.25, 450),
        ] {
            let screen = MonitorGeom { x, y, w, h };
            let tray = TrayRect {
                x: x + w - 40,
                y: y + h - 48,
                width: 32,
                height: 32,
            };
            assert_eq!(frame_height_px(360., scale) as i32, width);
            let mut start = 598.;
            for target in [450., 598., 450., 598.] {
                let mut last = 0;
                for ms in (0..=248).step_by(4).chain([250]) {
                    let t = ease_out_cubic(ms as f64 / 250.);
                    let height = frame_height_px(start + (target - start) * t, scale) as i32;
                    let (left, top) = anchored_panel_pos(tray, Some(screen), width, height);
                    assert!(left >= x + EDGE_MARGIN && left + width <= x + w - EDGE_MARGIN);
                    assert!(top >= y + EDGE_MARGIN);
                    assert_eq!(top + height, tray.y - EDGE_MARGIN);
                    last = height;
                }
                assert_eq!(last, frame_height_px(target, scale) as i32);
                start = target;
            }
        }
    }
}
