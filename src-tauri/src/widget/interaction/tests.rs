use super::super::{physical_widget_rect, WidgetAnchor};
use super::*;
use kimicodebar::storage::Settings;

const AREA: Rect = (0., 0., 2048., 1152.);

fn phase(phase: Phase, revision: u64) -> WidgetLayout {
    WidgetLayout {
        phase,
        edge: Some("right"),
        revision,
        ..WidgetLayout::INITIAL
    }
}

#[test]
fn strip_reveals_immediately_and_handle_alone_never_opens_details() {
    let mut h = Hover::default();
    let t = Instant::now();
    let strip = phase(Phase::Strip, 1);
    assert_eq!(
        h.advance(strip, Hit::Handle, false, (0, 0), t),
        Some(Phase::Revealing)
    );
    let reveal = phase(Phase::Revealing, 2);
    assert_eq!(h.advance(reveal, Hit::Handle, false, (0, 0), t), None);
    assert_eq!(
        h.advance(
            reveal,
            Hit::Outside,
            false,
            (0, 0),
            t + SLIDE - Duration::from_millis(1)
        ),
        None
    );
    assert_eq!(
        h.advance(reveal, Hit::Handle, false, (0, 0), t + SLIDE),
        Some(Phase::Compact)
    );
    let compact = phase(Phase::Compact, 3);
    let now = t + Duration::from_secs(5);
    assert_eq!(h.advance(compact, Hit::Handle, false, (0, 0), now), None);
    assert_eq!(h.advance(compact, Hit::Body, false, (0, 0), now), None);
    assert_eq!(
        h.advance(
            compact,
            Hit::Body,
            false,
            (0, 0),
            now + Duration::from_millis(299)
        ),
        None
    );
    assert_eq!(
        h.advance(
            compact,
            Hit::Body,
            false,
            (0, 0),
            now + Duration::from_millis(300)
        ),
        Some(Phase::Details)
    );
}

#[test]
fn reenter_cancels_two_second_hide_and_free_widgets_return_to_compact() {
    for phase in [Phase::Compact, Phase::Details] {
        let mut h = Hover::default();
        let layout = WidgetLayout {
            phase,
            edge: Some("right"),
            ..WidgetLayout::INITIAL
        };
        let t = Instant::now();
        let advance = |h: &mut Hover, ms, hit| {
            h.advance(layout, hit, false, (0, 0), t + Duration::from_millis(ms))
        };
        assert_eq!(advance(&mut h, 0, Hit::Outside), None);
        assert_eq!(advance(&mut h, 1999, Hit::Outside), None);
        assert_eq!(advance(&mut h, 2000, Hit::Handle), None);
        assert_eq!(advance(&mut h, 2005, Hit::Outside), None);
        assert_eq!(advance(&mut h, 4004, Hit::Outside), None);
        assert_eq!(advance(&mut h, 4005, Hit::Outside), Some(Phase::Docking));
    }
    let mut h = Hover::default();
    let t = Instant::now();
    let free = WidgetLayout {
        phase: Phase::Details,
        ..WidgetLayout::INITIAL
    };
    assert_eq!(h.advance(free, Hit::Outside, false, (0, 0), t), None);
    assert_eq!(
        h.advance(free, Hit::Outside, false, (0, 0), t + RETRACT),
        Some(Phase::Compact)
    );
}

#[test]
fn releasing_directly_on_the_strip_does_not_reopen_it() {
    let mut h = Hover::default();
    let t = Instant::now();
    let closing = phase(Phase::Docking, 11);
    assert_eq!(h.advance(closing, Hit::Handle, false, (0, 0), t), None);
    assert_eq!(
        h.advance(closing, Hit::Handle, false, (0, 0), t + SLIDE),
        Some(Phase::Strip)
    );
    let rest = phase(Phase::Strip, 12);
    assert_eq!(
        h.advance(rest, Hit::Handle, false, (0, 0), t + RETRACT),
        None
    );
    assert_eq!(
        h.advance(rest, Hit::Outside, false, (0, 0), t + RETRACT),
        None
    );
    assert_eq!(
        h.advance(rest, Hit::Handle, false, (0, 0), t + RETRACT),
        Some(Phase::Revealing)
    );
}

#[test]
fn holding_and_dragging_never_start_hover_or_retract_timers() {
    let mut h = Hover::default();
    let t = Instant::now();
    for state in [
        Phase::Dragging,
        Phase::Compact,
        Phase::Details,
        Phase::Strip,
    ] {
        for hit in [Hit::Body, Hit::Outside, Hit::Handle] {
            for delay in [0, 60] {
                assert_eq!(
                    h.advance(
                        phase(state, 1),
                        hit,
                        true,
                        (0, 0),
                        t + Duration::from_secs(delay)
                    ),
                    None
                );
            }
        }
    }
}

#[test]
fn shape_change_and_out_of_order_read_cannot_reuse_an_old_deadline() {
    let mut h = Hover::default();
    let t = Instant::now();
    assert_eq!(
        h.advance(phase(Phase::Compact, 4), Hit::Body, false, (0, 0), t),
        None
    );
    assert_eq!(
        h.advance(
            phase(Phase::Compact, 5),
            Hit::Body,
            false,
            (0, 0),
            t + HOVER
        ),
        None
    );
    assert_eq!(
        h.advance(
            phase(Phase::Compact, 5),
            Hit::Body,
            true,
            (0, 0),
            t + HOVER * 2
        ),
        None
    );
    assert_eq!(
        h.advance(
            phase(Phase::Compact, 5),
            Hit::Body,
            false,
            (0, 0),
            t + HOVER * 3
        ),
        None
    );
}

#[test]
fn moving_along_the_strip_rearms_it_after_a_drop_without_synthetic_reentry() {
    let mut hover = Hover::default();
    let t = Instant::now();
    let mut closing = phase(Phase::Docking, 7);
    closing.edge = Some("top");
    let settled = WidgetLayout {
        phase: Phase::Strip,
        revision: 8,
        ..closing
    };
    let p = (1808, 19);
    assert_eq!(hover.advance(closing, Hit::Handle, false, p, t), None);
    assert_eq!(
        hover.advance(closing, Hit::Handle, false, p, t + SLIDE),
        Some(Phase::Strip)
    );
    assert_eq!(
        hover.advance(settled, Hit::Handle, false, p, t + SLIDE),
        None
    );
    assert_eq!(
        hover.advance(settled, Hit::Handle, false, (1807, 19), t + SLIDE),
        None
    );
    assert_eq!(
        hover.advance(settled, Hit::Handle, false, (1792, 12), t + SLIDE),
        Some(Phase::Revealing)
    );
}

#[test]
fn dragging_from_strip_card_or_ball_gives_the_same_center_threshold() {
    for (w, h) in [DOCK_SIZE, RAIL_SIZE, free_size(WidgetMode::Ball)] {
        for (distance, edge) in [(46., Some("right")), (46.1, None), (80., None)] {
            let p = (AREA.2 - distance, 240.);
            let bounds = drag_frame((p.0 - w / 2., p.1 - h / 2., w, h), p, WidgetMode::Ball);
            assert_eq!(drag_edge(bounds, AREA, WidgetMode::Ball, true), edge);
            assert_eq!(drag_layout(bounds, AREA, WidgetMode::Ball, true).edge, edge);
        }
    }
}

#[test]
fn preview_and_drop_agree_across_dpi_corners_and_overshoot() {
    for scale in [1.0, 1.25, 1.5, 2.0] {
        let area = (-1920. / scale, 40. / scale, 1920. / scale, 1040. / scale);
        for mode in [WidgetMode::Ball, WidgetMode::Bar] {
            let (w, h) = drag_size(mode);
            for (x, y, expected) in [
                (-4., -5., Some("left")),
                (area.2 - 2., 15., Some("right")),
                (area.2 + 20., area.3 + 15., Some("right")),
                (area.2 / 2., 4., Some("top")),
                (area.2 / 2., area.3 - 3., None),
                (area.2 / 2., area.3 / 2., None),
            ] {
                let moved = (area.0 + x - w / 2., area.1 + y - h / 2., w, h);
                let preview = drag_layout(moved, area, mode, true);
                let (rest, edge) = drop_target(moved, area, mode, true);
                assert_eq!(preview.edge, expected);
                assert_eq!(edge, expected);
                if let Some((x, y)) = preview.strip {
                    assert!(x >= 0. && y >= 0. && x + rest.2 <= w && y + rest.3 <= h);
                    let drawn =
                        physical_widget_rect((moved.0 + x, moved.1 + y, rest.2, rest.3), scale);
                    assert_eq!(drawn, physical_widget_rect(rest, scale));
                }
                let (free, none) = drop_target(moved, area, mode, false);
                assert!(none.is_none() && drag_layout(moved, area, mode, false).strip.is_none());
                let (x, y, w, h) = physical_widget_rect(free, scale);
                assert!(x >= -1920 && x + w <= 0 && y >= 40 && y + h <= 1080);
            }
        }
    }
}

#[test]
fn all_three_handles_survive_restore_and_edge_clamping_for_both_modes() {
    for mode in [WidgetMode::Ball, WidgetMode::Bar] {
        for edge in ["left", "right", "top"] {
            for position in [(0., 0.), (400., 440.), (3000., 3000.)] {
                let (strip, _) =
                    presentation(AREA, position, mode, Some(edge), Phase::Strip, false);
                for phase in [
                    Phase::Compact,
                    Phase::Revealing,
                    Phase::Details,
                    Phase::Docking,
                ] {
                    let (rect, layout) =
                        presentation(AREA, position, mode, Some(edge), phase, false);
                    assert!(
                        rect.0 >= 0.
                            && rect.1 >= 0.
                            && rect.0 + rect.2 <= AREA.2
                            && rect.1 + rect.3 <= AREA.3
                    );
                    let (x, y) = layout.strip.unwrap();
                    assert_eq!((rect.0 + x, rect.1 + y), (strip.0, strip.1));
                    for scale in [1., 1.25, 1.5, 2.] {
                        let (_, _, w, h) = physical_widget_rect(rect, scale);
                        let (sx, sy, sw, sh) =
                            physical_widget_rect((x, y, strip.2, strip.3), scale);
                        for point in [(sx, sy), (sx + sw - 1, sy + sh - 1)] {
                            assert_eq!(layout.hit(point, (w, h)), Hit::Handle);
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn the_bar_bridge_is_interactive_but_transparent_rail_padding_passes_through() {
    let (_, bar) = presentation(
        AREA,
        (0., 200.),
        WidgetMode::Bar,
        Some("left"),
        Phase::Compact,
        false,
    );
    assert_eq!(bar.hit((16, 43), (192, 88)), Hit::Handle);
    assert_eq!(bar.hit((16, 3), (192, 88)), Hit::Outside);
    let (_, rail) = presentation(
        AREA,
        (900., 0.),
        WidgetMode::Ball,
        Some("top"),
        Phase::Details,
        false,
    );
    assert_eq!(rail.hit((25, 6), (176, 108)), Hit::Outside);
    assert_eq!(rail.hit((80, 6), (176, 108)), Hit::Handle);
    assert_eq!(rail.hit((25, 25), (176, 108)), Hit::Body);
}

#[test]
fn disabling_docking_releases_a_saved_strip_without_mutating_the_saved_anchor() {
    let mut settings = Settings {
        widget_dock_edge: Some("right".into()),
        widget_x: Some(2036.),
        widget_y: Some(420.),
        widget_auto_dock: false,
        ..Settings::default()
    };
    let free = WidgetAnchor::from(&settings);
    assert!(free.edge.is_none());
    let (rect, _) = presentation(
        AREA,
        free.position.unwrap(),
        settings.widget_mode,
        free.edge,
        Phase::Compact,
        false,
    );
    assert_eq!(rect, (1952., 416., 96., 96.));
    settings.widget_auto_dock = true;
    let docked = WidgetAnchor::from(&settings);
    assert_eq!(docked.edge, Some("right"));
    assert_eq!(docked.position, Some((2036., 420.)));
}
