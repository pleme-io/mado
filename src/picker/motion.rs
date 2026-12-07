use std::cell::{Cell, RefCell};

use crate::config::{PickerMotionConfig, SpringConfig};
use crate::picker::component::OverlaySpec;
use crate::picker::spring::{Spring, SpringParams};

const ROW_REST: f32 = 1e-3;
const PIXEL_REST: f32 = 0.25;
const UNIT_REST: f32 = 1e-3;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PickerSprings {
    pub selection: SpringParams,
    pub resize: SpringParams,
    pub reveal: SpringParams,
}

impl PickerSprings {
    #[must_use]
    pub fn from_config(c: &PickerMotionConfig) -> Self {
        let p = |s: &SpringConfig, rest| SpringParams::from_ms(s.response_ms, s.damping, rest);
        Self {
            selection: p(&c.selection, ROW_REST),
            resize: p(&c.resize, PIXEL_REST),
            reveal: p(&c.reveal, UNIT_REST),
        }
    }
}

impl Default for PickerSprings {
    fn default() -> Self {
        Self::from_config(&PickerMotionConfig::default())
    }
}

#[derive(Debug, Default)]
pub struct MotionClock {
    now: Cell<f64>,
}

impl MotionClock {
    pub fn tick(&self, dt: f32) -> f64 {
        let dt = if dt.is_finite() {
            f64::from(dt.max(0.0))
        } else {
            0.0
        };
        self.now.set(self.now.get() + dt);
        self.now.get()
    }

    #[must_use]
    pub fn now(&self) -> f64 {
        self.now.get()
    }

    #[must_use]
    pub fn ahead(&self, dt: f32) -> f64 {
        self.now.get()
            + if dt.is_finite() {
                f64::from(dt.max(0.0))
            } else {
                0.0
            }
    }
}

#[derive(Debug)]
pub struct OverlayMotion {
    clock: Cell<f64>,
    enabled: Cell<bool>,
    settled: Cell<bool>,
    open: Cell<bool>,
    bar: Cell<Spring>,
    card_w: Cell<Spring>,
    card_h: Cell<Spring>,
    reveal: Cell<Spring>,
    closing: Cell<bool>,
    ghost: RefCell<Option<OverlaySpec>>,
}

impl Default for OverlayMotion {
    fn default() -> Self {
        Self::new()
    }
}

impl OverlayMotion {
    #[must_use]
    pub fn new() -> Self {
        Self::with_springs(PickerSprings::default())
    }

    #[must_use]
    pub fn with_springs(springs: PickerSprings) -> Self {
        Self {
            clock: Cell::new(0.0),
            enabled: Cell::new(true),
            settled: Cell::new(false),
            open: Cell::new(false),
            bar: Cell::new(Spring::new(0.0, springs.selection)),
            card_w: Cell::new(Spring::new(0.0, springs.resize)),
            card_h: Cell::new(Spring::new(0.0, springs.resize)),
            reveal: Cell::new(Spring::new(0.0, springs.reveal)),
            closing: Cell::new(false),
            ghost: RefCell::new(None),
        }
    }

    pub fn set_springs(&self, springs: PickerSprings) {
        for (cell, params) in [
            (&self.bar, springs.selection),
            (&self.card_w, springs.resize),
            (&self.card_h, springs.resize),
            (&self.reveal, springs.reveal),
        ] {
            let mut s = cell.get();
            s.set_params(params);
            cell.set(s);
        }
    }

    #[must_use]
    pub fn springs(&self) -> PickerSprings {
        PickerSprings {
            selection: self.bar.get().params(),
            resize: self.card_w.get().params(),
            reveal: self.reveal.get().params(),
        }
    }

    pub fn begin_frame(&self, now: f64, open: bool, enabled: bool) {
        self.clock.set(now);
        self.enabled.set(enabled);
        if open {
            self.closing.set(false);
            *self.ghost.borrow_mut() = None;
        } else {
            self.settled.set(false);
            if self.open.get() && enabled && self.ghost.borrow().is_some() {
                self.closing.set(true);
            }
        }
        self.open.set(open);
        let target = if open { 1.0 } else { 0.0 };
        let mut r = self.reveal.get();
        if enabled && (open || self.closing.get()) {
            r.update(target, now);
        } else {
            r.snap(target, now);
        }
        self.reveal.set(r);
    }

    #[must_use]
    pub fn reveal(&self) -> f32 {
        self.reveal.get().value().clamp(0.0, 1.0)
    }

    pub fn remember(&self, spec: &OverlaySpec) {
        if !self.closing.get() {
            *self.ghost.borrow_mut() = Some(spec.clone());
        }
    }

    #[must_use]
    pub fn ghost(&self) -> Option<(OverlaySpec, f32)> {
        if !self.closing.get() {
            return None;
        }
        if self.reveal.get().at_rest() {
            self.closing.set(false);
            *self.ghost.borrow_mut() = None;
            return None;
        }
        let alpha = self.reveal();
        self.ghost.borrow().clone().map(|spec| (spec, alpha))
    }

    #[must_use]
    pub fn closing(&self) -> bool {
        self.closing.get()
    }

    pub fn end_frame(&self) {
        self.settled.set(true);
    }

    #[must_use]
    pub fn bar_row(&self, target: f32) -> f32 {
        self.follow(&self.bar, target)
    }

    #[must_use]
    pub fn card(&self, w: f32, h: f32) -> (f32, f32) {
        (self.follow(&self.card_w, w), self.follow(&self.card_h, h))
    }

    #[must_use]
    pub fn in_flight(&self) -> bool {
        let moving = |c: &Cell<Spring>| !c.get().at_rest();
        moving(&self.reveal)
            || (self.open.get()
                && [&self.bar, &self.card_w, &self.card_h]
                    .into_iter()
                    .any(moving))
    }

    fn follow(&self, cell: &Cell<Spring>, target: f32) -> f32 {
        let now = self.clock.get();
        let mut s = cell.get();
        if self.settled.get() && self.enabled.get() {
            s.update(target, now);
        } else {
            s.snap(target, now);
        }
        cell.set(s);
        s.value()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FRAME: f64 = 1.0 / 60.0;

    fn frame(m: &OverlayMotion, now: f64, target: f32) -> f32 {
        m.begin_frame(now, true, true);
        let v = m.bar_row(target);
        m.end_frame();
        v
    }

    fn spec() -> OverlaySpec {
        use crate::picker::component::{LineRole, OverlayLine};
        OverlaySpec::new(
            crate::config::PickerAnchor::Center,
            vec![OverlayLine::new("▶ session", LineRole::Title)],
        )
    }

    #[test]
    fn the_first_frame_after_opening_places_the_bar_without_travel() {
        let m = OverlayMotion::new();
        assert_eq!(frame(&m, 10.0, 4.0), 4.0);
        m.begin_frame(10.0 + FRAME, true, true);
        let _ = m.bar_row(4.0);
        m.end_frame();
        assert!(m.bar.get().at_rest());
    }

    #[test]
    fn moving_the_selection_glides_the_bar_and_lands_on_the_row() {
        let m = OverlayMotion::new();
        frame(&m, 1.0, 0.0);
        let first = frame(&m, 1.0, 1.0);
        assert_eq!(first, 0.0, "the bar starts where it was");
        let mid = frame(&m, 1.05, 1.0);
        assert!(mid > 0.0 && mid < 1.0, "{mid}");
        assert!(m.in_flight());
        assert_eq!(frame(&m, 2.0, 1.0), 1.0);
        assert!(m.bar.get().at_rest());
    }

    #[test]
    fn a_new_selection_mid_glide_carries_the_bar_on_without_a_jolt() {
        let m = OverlayMotion::new();
        frame(&m, 1.0, 0.0);
        frame(&m, 1.0, 1.0);
        let mut now = 1.0;
        let mut xs = Vec::new();
        for k in 0..6 {
            now += FRAME;
            xs.push(frame(&m, now, 1.0 + (k / 2) as f32));
        }
        let speeds: Vec<f32> = xs.windows(2).map(|w| w[1] - w[0]).collect();
        assert!(speeds.iter().all(|s| *s > 0.0), "{xs:?}");
        for w in speeds.windows(2) {
            assert!(
                w[1] < w[0] * 2.0,
                "a retarget must not kick the bar forward: {speeds:?}"
            );
        }
    }

    #[test]
    fn a_live_row_update_does_not_restart_an_in_flight_resize() {
        let m = OverlayMotion::new();
        m.begin_frame(1.0, true, true);
        let _ = m.card(400.0, 300.0);
        m.end_frame();
        m.begin_frame(1.0, true, true);
        let _ = m.card(200.0, 300.0);
        m.end_frame();
        m.begin_frame(1.0 + 3.0 * FRAME, true, true);
        let (w0, _) = m.card(200.0, 300.0);
        m.end_frame();
        let v0 = m.card_w.get().velocity();
        m.begin_frame(1.0 + 3.0 * FRAME, true, true);
        let (w1, _) = m.card(210.0, 300.0);
        m.end_frame();
        assert_eq!(w1, w0, "a new width never jumps the card");
        assert_eq!(m.card_w.get().velocity(), v0, "nor resets its motion");
        m.begin_frame(1.0 + 4.0 * FRAME, true, true);
        let (w2, _) = m.card(210.0, 300.0);
        m.end_frame();
        assert!(w2 < w1 && w2 > 210.0, "{w1} -> {w2}");
    }

    #[test]
    fn closing_and_reopening_never_animates_from_the_last_session() {
        let m = OverlayMotion::new();
        frame(&m, 1.0, 7.0);
        m.begin_frame(2.0, false, true);
        assert_eq!(frame(&m, 3.0, 0.0), 0.0);
    }

    #[test]
    fn the_card_resizes_smoothly_when_the_result_set_changes() {
        let m = OverlayMotion::new();
        m.begin_frame(1.0, true, true);
        assert_eq!(m.card(400.0, 300.0), (400.0, 300.0), "opens at full size");
        m.end_frame();
        m.begin_frame(1.0, true, true);
        let _ = m.card(250.0, 100.0);
        m.end_frame();
        m.begin_frame(1.07, true, true);
        let (w, h) = m.card(250.0, 100.0);
        m.end_frame();
        assert!(w < 400.0 && w > 250.0, "{w}");
        assert!(h < 300.0 && h > 100.0, "{h}");
        assert!(m.in_flight());
        m.begin_frame(3.0, true, true);
        assert_eq!(m.card(250.0, 100.0), (250.0, 100.0));
        m.end_frame();
        m.begin_frame(3.0 + FRAME, true, true);
        assert!(!m.in_flight());
    }

    #[test]
    fn opening_reveals_the_card_from_nothing_and_settles_fully_open() {
        let m = OverlayMotion::new();
        m.begin_frame(1.0, true, true);
        assert_eq!(m.reveal(), 0.0);
        let mut now = 1.0;
        let mut prev = 0.0;
        for _ in 0..60 {
            now += FRAME;
            m.begin_frame(now, true, true);
            let r = m.reveal();
            assert!(r >= prev, "{prev} -> {r}");
            prev = r;
        }
        assert_eq!(m.reveal(), 1.0);
        assert!(!m.in_flight());
    }

    #[test]
    fn closing_leaves_a_ghost_that_fades_out_and_then_clears() {
        let m = OverlayMotion::new();
        m.begin_frame(1.0, true, true);
        m.remember(&spec());
        m.begin_frame(5.0, true, true);
        m.remember(&spec());
        m.end_frame();
        m.begin_frame(5.0, false, true);
        assert!(m.closing());
        let (_, a0) = m.ghost().expect("a ghost right after close");
        assert!((a0 - 1.0).abs() < 1e-6);
        m.begin_frame(5.0 + 4.0 * FRAME, false, true);
        let (_, mid) = m.ghost().expect("still fading");
        assert!(mid > 0.0 && mid < 1.0, "{mid}");
        assert!(m.in_flight());
        m.begin_frame(8.0, false, true);
        assert!(m.ghost().is_none());
        assert!(!m.closing(), "the clearing frame ends the close");
        assert!(!m.in_flight());
    }

    #[test]
    fn reopening_mid_close_reverses_from_where_the_fade_was() {
        let m = OverlayMotion::new();
        m.begin_frame(1.0, true, true);
        m.begin_frame(5.0, true, true);
        m.remember(&spec());
        m.begin_frame(5.0, false, true);
        m.begin_frame(5.0 + 5.0 * FRAME, false, true);
        let fading = m.reveal();
        assert!(fading > 0.0 && fading < 1.0);
        m.begin_frame(5.0 + 5.0 * FRAME, true, true);
        assert!(!m.closing());
        assert_eq!(m.reveal(), fading, "no pop back to empty or to full");
        m.begin_frame(5.0 + 30.0 * FRAME, true, true);
        assert!(m.reveal() > fading);
    }

    #[test]
    fn reduced_motion_never_leaves_a_ghost_and_shows_the_card_at_once() {
        let r = OverlayMotion::new();
        r.begin_frame(1.0, true, false);
        assert_eq!(r.reveal(), 1.0);
        r.remember(&spec());
        r.begin_frame(2.0, false, false);
        assert!(!r.closing());
        assert!(r.ghost().is_none());
        assert_eq!(r.reveal(), 0.0);
        assert!(!r.in_flight());
    }

    #[test]
    fn an_overlay_that_never_drew_a_spec_leaves_no_stale_ghost() {
        let m = OverlayMotion::new();
        m.begin_frame(1.0, true, true);
        m.remember(&spec());
        m.begin_frame(2.0, true, true);
        m.begin_frame(3.0, false, true);
        assert!(
            !m.closing(),
            "a search bar closing must not replay an old picker"
        );
        assert!(m.ghost().is_none());
    }

    #[test]
    fn a_spring_left_moving_by_a_close_never_keeps_the_frame_loop_busy() {
        let m = OverlayMotion::new();
        frame(&m, 1.0, 0.0);
        frame(&m, 1.0, 9.0);
        frame(&m, 1.0 + FRAME, 9.0);
        m.begin_frame(1.0 + 2.0 * FRAME, false, true);
        m.begin_frame(10.0, false, true);
        assert!(!m.bar.get().at_rest());
        assert!(!m.in_flight(), "a closed picker owes no frames");
    }

    #[test]
    fn every_default_spring_period_is_a_shared_motion_token() {
        let d = ishou_tokens::motion::Motion::default().duration;
        let tokens: Vec<f32> = [d.instant_ms, d.fast_ms, d.base_ms, d.slow_ms, d.hero_ms]
            .iter()
            .map(|v| f32::from(*v) / 1000.0)
            .collect();
        let s = OverlayMotion::new().springs();
        for (name, p) in [
            ("selection", s.selection),
            ("resize", s.resize),
            ("reveal", s.reveal),
        ] {
            assert!(
                tokens.iter().any(|tok| (tok - p.response()).abs() < 1e-6),
                "{name} = {}s is not an ishou motion token",
                p.response()
            );
            assert_eq!(p.damping(), 1.0, "{name} is critically damped by default");
        }
    }

    #[test]
    fn configured_springs_reach_every_moving_part() {
        let mut c = PickerMotionConfig::default();
        c.selection.response_ms = 400;
        c.reveal.damping = 0.7;
        let m = OverlayMotion::new();
        m.set_springs(PickerSprings::from_config(&c));
        assert!((m.springs().selection.response() - 0.4).abs() < 1e-6);
        assert!((m.springs().reveal.damping() - 0.7).abs() < 1e-6);
        assert_eq!(m.card_h.get().params(), m.card_w.get().params());
    }

    #[test]
    fn reduced_motion_snaps_every_move() {
        let m = OverlayMotion::new();
        frame(&m, 1.0, 0.0);
        m.begin_frame(1.0, true, false);
        assert_eq!(m.bar_row(5.0), 5.0);
        m.end_frame();
        assert!(!m.in_flight());
    }

    #[test]
    fn the_frame_clock_keeps_every_frame_distinct_where_an_f32_uptime_cannot() {
        let uptime: f32 = 14.0 * 86_400.0;
        assert_eq!(
            uptime + 1.0 / 60.0,
            uptime,
            "an f32 seconds-since-start clock cannot see one frame after two weeks"
        );
        let clock = MotionClock::default();
        clock.tick(uptime);
        let mut prev = clock.now();
        for _ in 0..10 {
            let now = clock.tick(1.0 / 60.0);
            assert!((now - prev - 1.0 / 60.0).abs() < 1e-6, "{prev} -> {now}");
            prev = now;
        }
        assert_eq!(clock.tick(f32::NAN), prev);
        assert_eq!(clock.tick(-1.0), prev);
        assert!(clock.ahead(0.5) > prev);
    }

    #[test]
    fn the_motion_clock_is_exact_after_weeks_of_uptime() {
        let m = OverlayMotion::new();
        let start = 14.0 * 86_400.0;
        frame(&m, start, 0.0);
        frame(&m, start, 1.0);
        let mut now = start;
        let mut xs = Vec::new();
        for _ in 0..8 {
            now += FRAME;
            xs.push(frame(&m, now, 1.0));
        }
        for w in xs.windows(2) {
            assert!(w[1] > w[0], "every frame moves the bar: {xs:?}");
        }
    }
}
